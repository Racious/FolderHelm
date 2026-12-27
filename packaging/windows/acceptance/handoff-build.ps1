<#
.SYNOPSIS
在隔離的副本建置可驗收更新交接的測試包。由 run.ps1 -Handoff 呼叫，不修改取出的原始碼，也不安裝。
.DESCRIPTION
0.1.0 與 0.1.1 來自同一份原始碼，加入 handoff-probe.rs 並改用當場產生的臨時公鑰，不是正式發行檔。
所有替換都先確認唯一命中，之後再核對副本只有預期的檔案不同。

Work 與 Kit 必須是空資料夾。成品只寫入 Kit：
  old.msi                       測試版 0.1.0
  origin\<測資>\                0.1.1 的更新清單、簽章與套件，內容正確或刻意做壞
  origin\releases.json          互動驗收用的版本資訊
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Repository, [Parameter(Mandatory)][string]$Work, [Parameter(Mandatory)][string]$Kit)
. (Join-Path $PSScriptRoot 'checks.ps1')
. (Join-Path $PSScriptRoot 'handoff.ps1')

foreach ($folder in $Work, $Kit) {
    Assert-That (@([IO.Directory]::GetFileSystemEntries($folder)).Count -eq 0) '工作資料夾不是空的'
}
$utf8 = New-Object Text.UTF8Encoding $false
$source = Join-Path $Work 'src'
$null = New-Item -ItemType Directory -Path $source
# 只取出已提交的檔案，不更動 index 與工作樹。
& git -C $Repository checkout-index --all "--prefix=$($source.Replace('\', '/'))/"
Assert-That ($LASTEXITCODE -eq 0) '無法複製原始碼'
$packaging = Join-Path $source 'packaging\windows'
Import-Module (Join-Path $packaging 'FolderHelm.Msi.psm1')

function Get-SourceFiles {
    $files = @{}
    foreach ($file in Get-ChildItem -LiteralPath $source -Recurse -File -Force) {
        $name = $file.FullName.Substring($source.Length + 1)
        if (-not $name.StartsWith('target\')) { $files[$name] = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash }
    }
    $files
}
# 副本的檔案必須恰好是這些不同：$Changed 有更動，$Added 是新增，沒有缺少。
function Assert-Changes([hashtable]$Before, [hashtable]$After, [string[]]$Changed, [string[]]$Added) {
    $different = @($After.Keys | Where-Object { $Before.ContainsKey($_) -and $Before[$_] -cne $After[$_] } | Sort-Object)
    $new = @($After.Keys | Where-Object { -not $Before.ContainsKey($_) } | Sort-Object)
    Assert-That (($different -join '|') -ceq (@($Changed | Sort-Object) -join '|')) "副本更動的檔案不符：$($different -join '、')"
    Assert-That (($new -join '|') -ceq (@($Added | Sort-Object) -join '|')) "副本新增的檔案不符：$($new -join '、')"
    Assert-That (@($Before.Keys | Where-Object { -not $After.ContainsKey($_) }).Count -eq 0) '副本缺少檔案'
}

$original = Get-SourceFiles
$signer = $null
try {
    # 私鑰只在這個程序的記憶體。它等兩版都建置完成後才簽署。
    $sets = Join-Path $Kit 'origin'
    $null = New-Item -ItemType Directory -Path $sets
    $signer = Start-Signer $packaging $sets
    $publicKey = $signer.PublicKey
    $keyFile = 'src\update\verify\production-public-key.hex'
    $production = [IO.File]::ReadAllText((Join-Path $source $keyFile))
    Assert-That ($production -cmatch '\A[0-9a-f]{64}\z' -and $production -cne $publicKey) '臨時公鑰與正式公鑰沒有區隔'

    $edits = @(Get-ProbeEdits)
    [IO.File]::WriteAllText((Join-Path $source $keyFile), $publicKey, $utf8)
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'handoff-probe.rs') -Destination (Join-Path $source 'src\update\probe.rs')
    foreach ($edit in $edits) { Edit-Source $source $edit.File $edit.Old $edit.New }

    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $source 'target' }
    $payload = Join-Path $target 'x86_64-pc-windows-msvc\release\folderhelm.exe'
    $manifests = @{}
    foreach ($file in 'Cargo.toml', 'Cargo.lock') { $manifests[$file] = [IO.File]::ReadAllText((Join-Path $source $file)) }
    $fingerprints = @{}
    foreach ($version in $OldVersion, $NewVersion) {
        $changed = @($keyFile) + @($edits | ForEach-Object { $_.File } | Sort-Object -Unique)
        foreach ($file in $manifests.Keys) {
            $text = Set-ManifestVersion $manifests[$file] $version
            [IO.File]::WriteAllText((Join-Path $source $file), $text, $utf8)
            # 其中一版與目前的版本相同，不算更動。
            if ($text -cne $manifests[$file]) { $changed += $file }
        }
        # 新版內建由舊測試包實測的指紋。
        if ($version -ceq $NewVersion) { Edit-Source $source 'src\update\cleanup\history.rs' (Get-HistoryText) (Get-HistoryText $fingerprints[$OldVersion]) }
        Assert-Changes $original (Get-SourceFiles) $changed @('src\update\probe.rs')
        # 沿用正式的建置與檢查；輸出都在副本。
        $built = @(& (Join-Path $packaging 'build.ps1'))
        Assert-That ($built.Count -eq 1 -and $built[0].Version -ceq $version) "建置 $version 沒有唯一的結果"
        Copy-Item -LiteralPath $built[0].Path -Destination (Join-Path $Work "$version.msi")
        Copy-Item -LiteralPath $payload -Destination (Join-Path $Work "$version.exe")
        $fingerprints[$version] = & (Join-Path $packaging 'assistant-fingerprint.ps1') -Path (Join-Path $Work "$version.msi") -Version $version -Payload (Join-Path $Work "$version.exe")
    }

    $old = Join-Path $Work "$OldVersion.msi"
    $new = Join-Path $Work "$NewVersion.msi"
    $failing = Join-Path $Work 'fail.msi'
    New-FailingPackage $new $failing
    New-TestPackage $old (Join-Path $Kit 'old.msi')
    $name = Get-PackageFileName $NewVersion
    foreach ($set in $HandoffSets.Keys) {
        $null = New-Item -ItemType Directory -Path (Join-Path $sets $set)
        $from = switch ($set) { 'fail' { $failing } 'mismatched' { $old } default { $new } }
        New-TestPackage $from (Join-Path $sets "$set\$name") -Logged -Queries $HandoffSets[$set]
    }
    $signed = Complete-Signer $signer
}
finally { if ($signer) { Stop-Signer $signer } }

$release = [ordered]@{
    tag_name = "v$NewVersion"; name = "FolderHelm v$NewVersion（同源測試版）"; draft = $false; prerelease = $false
    html_url = 'https://example.invalid/not-used'; assets = @(); body = "## 隔離驗收`n`n- 這是同源測試版，不是正式發行檔。"
}
[IO.File]::WriteAllText((Join-Path $sets 'releases.json'), (ConvertTo-Json $release), $utf8)

$describe = {
    param([string]$Path, [string]$ExeVersion)
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenReadOnly($Path)
    try {
        $properties = @{}
        foreach ($row in $database.Query('SELECT `Property`, `Value` FROM `Property`')) {
            $key, $value = $row.Split("`t")
            $properties[$key] = $value
        }
        [pscustomobject]@{
            Name = $properties.ProductName
            Version = $properties.ProductVersion
            ProductCode = $properties.ProductCode
            UpgradeCode = $properties.UpgradeCode
            Comment = $properties.ARPCOMMENTS
            InjectsFailure = @($database.Query('SELECT `Action` FROM `InstallExecuteSequence`')) -ccontains 'FailAcceptance'
            Size = (Get-Item -LiteralPath $Path).Length
            Sha256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
            ExeSize = $fingerprints[$ExeVersion].Size
            ExeSha256 = $fingerprints[$ExeVersion].SHA256
        }
    }
    finally { $database.Dispose() }
}
$fixtures = [pscustomobject]@{
    old = & $describe (Join-Path $Kit 'old.msi') $OldVersion
    new = & $describe (Join-Path $sets "good\$name") $NewVersion
    fail = & $describe (Join-Path $sets "fail\$name") $NewVersion
    mismatched = & $describe (Join-Path $sets "mismatched\$name") $OldVersion
    Origin = $signed
    PublicKey = $publicKey
    ProductionKey = $production
}
Assert-HandoffFixtures $fixtures
$fixtures
