<#
.SYNOPSIS
以官方 vpk 打包原型的 0.1.0 與 0.1.1，並用拋棄式金鑰簽署發行清單。
.DESCRIPTION
所有輸出都在 target\velopack-v2a。不執行安裝程式，也不發布；成品只供測試。
每個版本由各自的原始碼副本建置，版本號寫進執行檔。第一次執行會下載 vpk，並核對固定的 SHA-256。

  tools\            vpk
  output\<版本>\    套件、安裝程式、發行清單與簽章；0.1.1 的清單同時列出兩版
  trust\public-key  測試公鑰，刻意不放在發行資料夾
#>
[CmdletBinding()]
param()
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'

$id = 'FolderHelm.VelopackV1'
$executable = 'folderhelm-velopack.exe'
$vpkVersion = '1.2.161'
$vpkHash = 'AC9BE73846D9A7A76483F8684ABD1503CD50703B992727429DCDC045589C5E08'
$platform = 'x86_64-pc-windows-msvc'
$crate = Split-Path -Parent $PSScriptRoot
$repository = (Resolve-Path (Join-Path $crate '..\..')).ProviderPath
$root = Join-Path $repository 'target\velopack-v2a'
$utf8 = New-Object Text.UTF8Encoding $false

function Invoke-Tool([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$Program 失敗（$LASTEXITCODE）" }
}

function Get-Vpk {
    $package = Join-Path $root "tools\vpk.$vpkVersion.nupkg"
    if (-not (Test-Path -LiteralPath $package)) {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        (New-Object Net.WebClient).DownloadFile("https://api.nuget.org/v3-flatcontainer/vpk/$vpkVersion/vpk.$vpkVersion.nupkg", $package)
    }
    if ((Get-FileHash -LiteralPath $package).Hash -cne $vpkHash) { throw "vpk 的 SHA-256 與固定值不符：$package" }
    $folder = Join-Path $root 'tools\vpk'
    if (-not (Test-Path -LiteralPath $folder)) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($package, $folder)
    }
    Join-Path $folder 'tools\net8.0\any\vpk.dll'
}

# 建立只改了版本號與相依路徑的副本，不更動原始碼。
function Copy-Source([string]$Version) {
    $source = Join-Path $root "source\$Version"
    $null = New-Item -ItemType Directory -Path $source
    Copy-Item -LiteralPath (Join-Path $crate 'src') -Destination $source -Recurse
    Copy-Item -LiteralPath (Join-Path $repository 'src/update/pack/trust.rs') -Destination (Join-Path $source 'src/shared.rs')
    $shim = Join-Path $source 'src/trust.rs'
    [IO.File]::WriteAllText($shim, [IO.File]::ReadAllText($shim).Replace('../../../src/update/pack/trust.rs', 'shared.rs'), $utf8)
    foreach ($name in 'Cargo.toml' , 'Cargo.lock') {
        $text = [IO.File]::ReadAllText((Join-Path $crate $name)).Replace("`r`n", "`n")
        $before = "name = `"folderhelm-velopack`"`nversion = `"0.1.0`""
        if (-not $text.Contains($before)) { throw "$name 的版本不是 0.1.0" }
        $text = $text.Replace($before, "name = `"folderhelm-velopack`"`nversion = `"$Version`"")
        $text = $text.Replace('path = "../.."', "path = '$repository'")
        [IO.File]::WriteAllText((Join-Path $source $name), $text, $utf8)
    }
    $source
}

$changed = 'TEMP', 'TMP', 'DOTNET_CLI_HOME', 'DOTNET_CLI_TELEMETRY_OPTOUT', 'CARGO_TARGET_DIR', 'RUSTFLAGS'
$previous = @{}
foreach ($name in $changed) { $previous[$name] = [Environment]::GetEnvironmentVariable($name) }
try {
    # 只刪除這個指令碼自己產生的資料夾。
    foreach ($name in 'source', 'app', 'output', 'trust', 'tmp') {
        $folder = Join-Path $root $name
        if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
    }
    foreach ($name in 'tools', 'home', 'source', 'app', 'output', 'trust', 'tmp') {
        $null = New-Item -ItemType Directory -Force -Path (Join-Path $root $name)
    }
    $env:TEMP = $env:TMP = Join-Path $root 'tmp'
    $env:DOTNET_CLI_HOME = Join-Path $root 'home'
    $env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
    $env:CARGO_TARGET_DIR = Join-Path $root 'build'
    $env:RUSTFLAGS = $null
    $vpk = Get-Vpk

    $feeds = @()
    $earlier = $null
    foreach ($version in '0.1.0', '0.1.1') {
        $source = Copy-Source $version
        # 兩版的執行檔在建置目錄中同名。cargo 認為某版已建置過時不會重寫，會留下另一版的檔案，因此先清除。
        Invoke-Tool 'cargo' @('clean', '--release', '--locked', '--target', $platform, '--package', 'folderhelm-velopack',
            '--manifest-path', (Join-Path $source 'Cargo.toml'))
        # 與正式版相同，靜態連結 C 執行階段。
        Invoke-Tool 'cargo' @('build', '--release', '--locked', '--target', $platform, '--manifest-path', (Join-Path $source 'Cargo.toml'),
            '--config', "target.$platform.rustflags=['-C','target-feature=+crt-static']")
        $app = Join-Path $root "app\$version"
        $null = New-Item -ItemType Directory -Path $app
        Copy-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$platform\release\$executable") -Destination $app

        $output = Join-Path $root "output\$version"
        # vpk 依資料夾內既有的套件產生清單，因此先放入前一版。
        if ($earlier) { Copy-Item -LiteralPath $earlier -Destination $output -Recurse }
        $notes = Join-Path $root "tmp\notes-$version.md"
        $text = if ($version -ceq '0.1.0') { '第一版' } else { "預覽測試`n- 第二行" }
        [IO.File]::WriteAllText($notes, $text, $utf8)
        Invoke-Tool 'dotnet' @($vpk, 'pack', '--legacyConsole', '--skip-updates',
            '--packId', $id, '--packVersion', $version, '--packDir', $app, '--mainExe', $executable,
            '--channel', 'win', '--runtime', 'win-x64', '--outputDir', $output, '--releaseNotes', $notes,
            '--packTitle', 'FolderHelm Velopack V1', '--packAuthors', 'FolderHelm',
            '--delta', 'None', '--noPortable', '--shortcuts', 'None')
        $feeds += Join-Path $output 'releases.win.json'
        $earlier = $output
    }
    Invoke-Tool 'node' (@((Join-Path $PSScriptRoot 'sign-test.mjs'), (Join-Path $root 'trust\public-key')) + $feeds)
}
finally {
    foreach ($name in $changed) { [Environment]::SetEnvironmentVariable($name, $previous[$name]) }
}
Get-ChildItem -LiteralPath (Join-Path $root 'output') -Recurse -File | ForEach-Object {
    [pscustomobject]@{ File = $_.FullName.Substring($root.Length + 8); Size = $_.Length; SHA256 = (Get-FileHash -LiteralPath $_.FullName).Hash }
}
