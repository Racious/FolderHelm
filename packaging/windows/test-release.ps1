<#
.SYNOPSIS
測試 release.ps1：以無害的文字檔代替建置結果。所有輸出都在 target\tmp 下自建的資料夾，不建置、不連線，也不安裝。
#>
[CmdletBinding()]
param()
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
$repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).ProviderPath

$script:passed = 0
function Test-Case([string]$Name, [scriptblock]$Body) {
    & $Body
    $script:passed++
    "通過：$Name"
}
function Assert([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
function Assert-Fails([string]$Pattern, [scriptblock]$Body) {
    try { $null = & $Body } catch {
        Assert ($_.Exception.Message -match $Pattern) "錯誤訊息不符「$Pattern」：$($_.Exception.Message)"
        return
    }
    throw "應該失敗卻成功：$Pattern"
}

$root = Join-Path $repository "target\tmp\release 中文-$([guid]::NewGuid().ToString('N'))"
$source = Join-Path $root 'source'
$tools = Join-Path $source 'packaging\windows'
$saved = @{}
foreach ($name in 'GITHUB_OUTPUT', 'CARGO_TARGET_DIR', 'GIT_CONFIG_NOSYSTEM', 'GIT_CONFIG_GLOBAL') { $saved[$name] = [Environment]::GetEnvironmentVariable($name) }
try {
    $null = New-Item -ItemType Directory -Path $tools, (Join-Path $source 'src')
    $env:GITHUB_OUTPUT = $null
    $env:CARGO_TARGET_DIR = $null
    # 不沿用這台電腦的 git 設定。
    $env:GIT_CONFIG_NOSYSTEM = '1'
    $env:GIT_CONFIG_GLOBAL = Join-Path $root 'gitconfig'
    $utf8 = New-Object Text.UTF8Encoding $false
    [IO.File]::WriteAllText($env:GIT_CONFIG_GLOBAL, "[core]`n`tautocrlf = false`n[user]`n`tname = test`n`temail = test@example.invalid`n", $utf8)
    Get-ChildItem -LiteralPath $PSScriptRoot -File | Copy-Item -Destination $tools
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'tables') -Destination $tools -Recurse
    [IO.File]::WriteAllText((Join-Path $source 'Cargo.toml'), "[package]`nname = `"folderhelm`"`nversion = `"0.1.1`"`nedition = `"2024`"`n", $utf8)
    [IO.File]::WriteAllText((Join-Path $source 'Cargo.lock'), "version = 4`n`n[[package]]`nname = `"folderhelm`"`nversion = `"0.1.1`"`n", $utf8)
    [IO.File]::WriteAllText((Join-Path $source 'src\main.rs'), "fn main() {}`n", $utf8)
    [IO.File]::WriteAllText((Join-Path $source '.gitignore'), "/target/`n", $utf8)
    # 建置的替身：與 build.ps1 相同的位置與結果，只是執行檔是文字檔。
    [IO.File]::WriteAllText((Join-Path $tools 'build.ps1'), @'
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')
$target = Join-Path $PSScriptRoot '..\..\target'
$release = Join-Path $target 'x86_64-pc-windows-msvc\release'
$null = New-Item -ItemType Directory -Force -Path $release, (Join-Path $target 'packaging')
$payload = Join-Path $release 'folderhelm.exe'
[IO.File]::WriteAllText($payload, 'FolderHelm release test' + ('x' * 100000) + $env:FH_TEST_PAYLOAD)
$package = Join-Path $target "packaging\FolderHelm-$env:FH_TEST_VERSION-x64.msi"
if (Test-Path -LiteralPath $package) { Remove-Item -LiteralPath $package }
$null = New-FolderHelmPackage -Payload $payload -Version $env:FH_TEST_VERSION -Destination $package
if ($env:FH_TEST_DIRTY) { [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'generated.txt'), '') }
& (Join-Path $PSScriptRoot 'verify.ps1') -Path $package -Version $env:FH_TEST_VERSION -Payload $payload
if ($env:FH_TEST_TWICE) { 'extra' }
'@, (New-Object Text.UTF8Encoding $true))
    foreach ($arguments in @('init', '--quiet', '--initial-branch=main'), @('add', '.'), @('commit', '--quiet', '-m', 'release')) {
        $null = & git -C $source @arguments
        Assert ($LASTEXITCODE -eq 0) "git $($arguments[0]) 失敗"
    }

    $release = Join-Path $tools 'release.ps1'
    $env:FH_TEST_VERSION = '0.1.1'
    $folder = Join-Path $root 'package'
    $output = Join-Path $root 'output.txt'
    $env:GITHUB_OUTPUT = $output
    $built = @(& $release -Tag 'v0.1.1' -BuildTo $folder)
    $env:GITHUB_OUTPUT = $null
    $msi = Join-Path $folder 'FolderHelm-0.1.1-x64.msi'
    $payload = Join-Path $folder 'folderhelm.exe'
    $expected = @{
        Tag = 'v0.1.1'; Package = $msi; Payload = $payload
        Size = "$((Get-Item -LiteralPath $msi).Length)"; SHA256 = (Get-FileHash -LiteralPath $msi).Hash.ToLowerInvariant()
        PayloadSize = "$((Get-Item -LiteralPath $payload).Length)"; PayloadSHA256 = (Get-FileHash -LiteralPath $payload).Hash.ToLowerInvariant()
    }

    Test-Case '建置後交出套件、執行檔、數值與候選指紋' {
        Assert ($built.Count -eq 1 -and $built[0].Version -ceq '0.1.1' -and $built[0].SHA256 -ceq $expected.PayloadSHA256) '沒有唯一的候選指紋'
        $names = @(Get-ChildItem -LiteralPath $folder | ForEach-Object { $_.Name })
        Assert ($names.Count -eq 2 -and $names -ccontains 'FolderHelm-0.1.1-x64.msi' -and $names -ccontains 'folderhelm.exe') "輸出的檔案不符：$($names -join '、')"
        $lines = "asset=FolderHelm-0.1.1-x64.msi", "size=$($expected.Size)", "sha256=$($expected.SHA256)", "payload_size=$($expected.PayloadSize)", "payload_sha256=$($expected.PayloadSHA256)", ''
        Assert ([IO.File]::ReadAllText($output) -ceq ($lines -join "`n")) '交出的數值不符'
    }
    Test-Case '交接後核對同一份套件，不寫出數值' {
        $env:GITHUB_OUTPUT = Join-Path $root 'unused.txt'
        try { $checked = @(& $release @expected) } finally { $env:GITHUB_OUTPUT = $null }
        Assert ($checked.Count -eq 1 -and (ConvertTo-Json $checked[0]) -ceq (ConvertTo-Json $built[0])) '候選指紋不同'
        Assert (-not (Test-Path -LiteralPath (Join-Path $root 'unused.txt'))) '核對時寫出了數值'
    }
    Test-Case '拒絕換過、改名或數值不同的套件與執行檔' {
        foreach ($name in 'Size', 'SHA256', 'PayloadSize', 'PayloadSHA256') {
            $wrong = $expected.Clone()
            $wrong[$name] = if ($name -like '*Size') { "$([int]$wrong[$name] + 1)" } else { 'a' * 64 }
            Assert-Fails '與建置時不同' { & $release @wrong }
        }
        $wrong = $expected.Clone()
        $wrong.Payload = Join-Path $root 'other.exe'
        [IO.File]::WriteAllText($wrong.Payload, 'other')
        Assert-Fails 'MSI 檢查未通過' { & $release @wrong }
        $wrong = $expected.Clone()
        $wrong.Package = Join-Path $root 'FolderHelm-test.msi'
        Copy-Item -LiteralPath $msi -Destination $wrong.Package
        Assert-Fails '檔名必須是' { & $release @wrong }
        $null = New-Item -ItemType Directory -Path (Join-Path $root 'next')
        $wrong.Tag = 'v0.1.2'
        $wrong.Package = Join-Path $root 'next\FolderHelm-0.1.2-x64.msi'
        Copy-Item -LiteralPath $msi -Destination $wrong.Package
        Assert-Fails 'MSI 檢查未通過' { & $release @wrong }
    }
    Test-Case '拒絕無效的 tag、既有的輸出與不同的版本' {
        foreach ($tag in '0.1.1', 'V0.1.1', 'v01.1.1', 'v0.1.1-rc', 'v256.0.0', 'v0.1.65536', 'v') {
            Assert-Fails 'tag 必須是|有效的三段數字|超過 MSI 上限' { & $release -Tag $tag -BuildTo (Join-Path $root 'none') }
        }
        Assert-Fails '輸出資料夾已存在' { & $release -Tag 'v0.1.1' -BuildTo $folder }
        Assert-Fails '不是唯一的 0\.1\.2' { & $release -Tag 'v0.1.2' -BuildTo (Join-Path $root 'none') }
        $env:FH_TEST_TWICE = '1'
        try { Assert-Fails '不是唯一的 0\.1\.1' { & $release -Tag 'v0.1.1' -BuildTo (Join-Path $root 'none') } } finally { $env:FH_TEST_TWICE = $null }
        Assert (-not (Test-Path -LiteralPath (Join-Path $root 'none'))) '拒絕後留下了輸出'
    }
    Test-Case '拒絕建置前後有變更的原始碼' {
        $env:FH_TEST_DIRTY = '1'
        try { Assert-Fails '建置後原始碼有變更' { & $release -Tag 'v0.1.1' -BuildTo (Join-Path $root 'none') } } finally { $env:FH_TEST_DIRTY = $null }
        Assert-Fails '建置前原始碼有變更' { & $release -Tag 'v0.1.1' -BuildTo (Join-Path $root 'none') }
        [IO.File]::Delete((Join-Path $tools 'generated.txt'))
    }
    Test-Case '拒絕隔離驗收的測試包' {
        # 標記取自探針的原始碼，兩邊不一致時這裡會失敗。
        $probe = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'acceptance\handoff-probe.rs'))
        Assert ($probe.Contains('.join("fha-probe")')) '探針不再使用這個標記'
        $env:FH_TEST_PAYLOAD = 'fha-probe'
        try { Assert-Fails '隔離驗收的測試版' { & $release -Tag 'v0.1.1' -BuildTo (Join-Path $root 'probe') } } finally { $env:FH_TEST_PAYLOAD = $null }
    }
}
finally {
    foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    $env:FH_TEST_VERSION = $null
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
"全部通過：$script:passed 項"
