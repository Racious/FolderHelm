<#
.SYNOPSIS
在指定的空資料夾建置 0.1.0 與 0.1.1，並產生四份測試包。由 run.ps1 呼叫，不修改取出的原始碼，也不安裝。
.DESCRIPTION
兩版來自同一份原始碼，只有版本不同，專供驗收，不是正式發行檔。
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Repository, [Parameter(Mandatory)][string]$Work, [Parameter(Mandatory)][string]$Kit)
. (Join-Path $PSScriptRoot 'checks.ps1')

$source = Join-Path $Work 'src'
# 只取出已提交的檔案，不更動 index 與工作樹。
$null = New-Item -ItemType Directory -Path $source
& git -C $Repository checkout-index --all "--prefix=$($source.Replace('\', '/'))/"
Assert-That ($LASTEXITCODE -eq 0) '無法複製原始碼'
$packaging = Join-Path $source 'packaging\windows'
Import-Module (Join-Path $packaging 'FolderHelm.Msi.psm1')

$utf8 = New-Object Text.UTF8Encoding $false
foreach ($name in 'old', 'new') {
    $version = if ($name -ceq 'old') { $OldVersion } else { $NewVersion }
    foreach ($file in 'Cargo.toml', 'Cargo.lock') {
        $path = Join-Path $source $file
        [IO.File]::WriteAllText($path, (Set-ManifestVersion ([IO.File]::ReadAllText($path)) $version), $utf8)
    }
    # 沿用正式的建置與檢查；輸出都在副本自己的 target。
    $built = @(& (Join-Path $packaging 'build.ps1'))
    Assert-That ($built.Count -eq 1 -and $built[0].Version -ceq $version) "建置 $version 沒有唯一的結果"
    Copy-Item -LiteralPath $built[0].Path -Destination (Join-Path $Kit "$name.msi")
    $executable = Join-Path $Work "$name.exe"
    Copy-Item -LiteralPath (Join-Path $source 'target\x86_64-pc-windows-msvc\release\folderhelm.exe') -Destination $executable
    $null = & (Join-Path $packaging 'verify.ps1') -Path (Join-Path $Kit "$name.msi") -Version $version -Payload $executable
}
$null = New-FolderHelmPackage -Payload (Join-Path $Work 'new.exe') -Version $NewVersion -Destination (Join-Path $Kit 'same.msi')
New-FailingPackage (Join-Path $Kit 'new.msi') (Join-Path $Kit 'fail.msi')

$fixtures = [ordered]@{}
foreach ($name in 'old', 'new', 'fail', 'same') {
    $path = Join-Path $Kit "$name.msi"
    $payload = Join-Path $Work $(if ($name -ceq 'old') { 'old.exe' } else { 'new.exe' })
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenReadOnly($path)
    try {
        $properties = @{}
        foreach ($row in $database.Query('SELECT `Property`, `Value` FROM `Property`')) {
            $key, $value = $row.Split("`t")
            $properties[$key] = $value
        }
        $fixtures[$name] = [pscustomobject]@{
            Name = $properties.ProductName
            Version = $properties.ProductVersion
            ProductCode = $properties.ProductCode
            UpgradeCode = $properties.UpgradeCode
            PackageCode = $database.GetSummary(9)
            InjectsFailure = @($database.Query('SELECT `Name` FROM `_Tables`')) -ccontains 'CustomAction'
            Sha256 = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
            ExeSha256 = (Get-FileHash -LiteralPath $payload -Algorithm SHA256).Hash.ToLowerInvariant()
        }
    }
    finally { $database.Dispose() }
}
$fixtures = [pscustomobject]$fixtures
Assert-Fixtures $fixtures
$fixtures
