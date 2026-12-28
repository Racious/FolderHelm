<#
.SYNOPSIS
核對 build.ps1 產生的套件內容，執行原型的全部測試，並確認沒有安裝任何東西。
.DESCRIPTION
只讀取成品，不執行安裝程式或套件內的任何檔案。
#>
[CmdletBinding()]
param()
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression

$id = 'FolderHelm.VelopackV1'
$crate = Split-Path -Parent $PSScriptRoot
$repository = (Resolve-Path (Join-Path $crate '..\..')).ProviderPath
$root = Join-Path $repository 'target\velopack-v2a'

function Assert-Equal($Actual, $Expected, [string]$What) {
    $actualText = @($Actual) -join "`n"
    $expectedText = @($Expected) -join "`n"
    if ($actualText -cne $expectedText) { throw "$What 不符`n預期：`n$expectedText`n實際：`n$actualText" }
}

function Get-Hash([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha.ComputeHash($Bytes)).Replace('-', '') } finally { $sha.Dispose() }
}

function Read-Entry($Archive, [string]$Name) {
    $stream = $Archive.GetEntry($Name).Open()
    $memory = New-Object IO.MemoryStream
    try { $stream.CopyTo($memory); , $memory.ToArray() } finally { $stream.Dispose() }
}

# 安裝會留下的項目：使用者資料夾、捷徑與解除安裝登錄。
function Get-InstallTrace {
    foreach ($base in $env:LOCALAPPDATA, $env:APPDATA) {
        Get-ChildItem -LiteralPath $base -Directory | Where-Object { $_.Name -match 'velopack|FolderHelm' } |
            ForEach-Object { "$($_.FullName) $($_.LastWriteTimeUtc.Ticks)" }
    }
    foreach ($place in 'Desktop', 'CommonDesktopDirectory', 'StartMenu', 'CommonStartMenu') {
        $folder = [Environment]::GetFolderPath($place)
        if ($folder) {
            Get-ChildItem -LiteralPath $folder -Recurse -Filter '*FolderHelm*.lnk' -ErrorAction SilentlyContinue |
                ForEach-Object { "$($_.FullName) $($_.LastWriteTimeUtc.Ticks)" }
        }
    }
    foreach ($hive in 'HKCU:\Software', 'HKLM:\Software', 'HKLM:\Software\WOW6432Node') {
        Get-ChildItem "$hive\Microsoft\Windows\CurrentVersion\Uninstall" -ErrorAction SilentlyContinue |
            Where-Object { "$($_.PSChildName) $($_.GetValue('DisplayName'))" -match 'velopack|FolderHelm' } |
            ForEach-Object { $_.Name }
    }
}

$before = @(Get-InstallTrace)
$packages = @{}
foreach ($version in '0.1.0', '0.1.1') {
    $output = Join-Path $root "output\$version"
    $name = "$id-$version-full.nupkg"
    $files = @("$id-win-Setup.exe", 'RELEASES', 'assets.win.json', 'releases.win.json', 'releases.win.json.sig', "$id-0.1.0-full.nupkg")
    if ($version -ceq '0.1.1') { $files += $name }
    Assert-Equal (Get-ChildItem -LiteralPath $output -Recurse -File | Sort-Object Name | ForEach-Object { $_.Name }) ($files | Sort-Object) "$version 的輸出檔案"

    $package = [IO.File]::ReadAllBytes((Join-Path $output $name))
    $packages[$version] = Get-Hash $package
    $executable = Join-Path $root "app\$version\folderhelm-velopack.exe"
    Assert-Equal (Get-ChildItem -LiteralPath (Join-Path $root "app\$version") -Recurse -File | ForEach-Object { $_.Name }) 'folderhelm-velopack.exe' "$version 的打包來源"

    $archive = New-Object IO.Compression.ZipArchive (New-Object IO.MemoryStream (, $package))
    try {
        $entries = @($archive.Entries | ForEach-Object { $_.FullName } | Sort-Object)
        Assert-Equal $entries (@('[Content_Types].xml', '_rels/.rels', "$id.nuspec", 'lib/app/FolderHelm Velopack V1_ExecutionStub.exe',
                'lib/app/Squirrel.exe', 'lib/app/folderhelm-velopack.exe', 'lib/app/sq.version') | Sort-Object) "$version 的套件內容"
        $program = Read-Entry $archive 'lib/app/folderhelm-velopack.exe'
        Assert-Equal (Get-Hash $program) (Get-FileHash -LiteralPath $executable).Hash "$version 的主程式"
        # 主程式自己帶有版本文字，確認不是把同一個執行檔包成兩版。
        $found = [regex]::Matches([Text.Encoding]::ASCII.GetString($program), 'FolderHelm\.VelopackV1 build ([0-9.]+);')
        Assert-Equal ($found | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique) $version "$version 主程式內的版本"
        [xml]$manifest = [Text.Encoding]::UTF8.GetString((Read-Entry $archive "$id.nuspec"))
        $metadata = $manifest.package.metadata
        Assert-Equal @($metadata.id, $metadata.version, $metadata.channel, $metadata.mainExe) @($id, $version, 'win', 'folderhelm-velopack.exe') "$version 的資訊檔"
    }
    finally { $archive.Dispose() }

    # 安裝程式是 vpk 的啟動程式加上完整套件，結尾必須就是同一個套件。
    $setup = [IO.File]::ReadAllBytes((Join-Path $output "$id-win-Setup.exe"))
    $tail = New-Object byte[] $package.Length
    [Array]::Copy($setup, $setup.Length - $tail.Length, $tail, 0, $tail.Length)
    Assert-Equal (Get-Hash $tail) $packages[$version] "$version 安裝程式內的套件"
    Write-Host "$version 套件 $($packages[$version])，主程式 $(Get-Hash $program)（$($program.Length) 位元組）"
}
if ($packages['0.1.0'] -ceq $packages['0.1.1']) { throw '兩個版本的套件相同' }

$changed = 'TEMP', 'TMP', 'CARGO_TARGET_DIR'
$previous = @{}
foreach ($name in $changed) { $previous[$name] = [Environment]::GetEnvironmentVariable($name) }
try {
    $env:TEMP = $env:TMP = Join-Path $root 'tmp'
    $env:CARGO_TARGET_DIR = Join-Path $repository 'target\velopack-v1'
    & cargo test --locked --manifest-path (Join-Path $crate 'Cargo.toml') | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "測試失敗（$LASTEXITCODE）" }
}
finally {
    foreach ($name in $changed) { [Environment]::SetEnvironmentVariable($name, $previous[$name]) }
}
Assert-Equal (Get-InstallTrace) $before '安裝痕跡'
Write-Host "安裝痕跡前後相同（$($before.Count) 項）。"
