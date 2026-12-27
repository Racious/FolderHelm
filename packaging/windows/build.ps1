<#
.SYNOPSIS
建置正式版執行檔並打包成 target\packaging\FolderHelm-<版本>-x64.msi。
.DESCRIPTION
版本只取自 Cargo.toml，執行檔只取自本次 cargo 建置的輸出。不安裝，也不簽署。
#>
[CmdletBinding()]
param()
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')

$metadata = Invoke-Cargo @('metadata', '--locked', '--no-deps', '--format-version', '1') | ConvertFrom-Json
$package = @($metadata.packages | Where-Object { $_.name -ceq 'folderhelm' })
if ($package.Count -ne 1) { throw '在 Cargo.toml 找不到 folderhelm 套件' }
$version = $package[0].version
$destination = Join-Path $metadata.target_directory "packaging\$(Get-PackageFileName $version)"
# 建置之前就移除，建置或打包失敗時不會留下舊成品。
if (Test-Path -LiteralPath $destination) { Remove-Item -LiteralPath $destination }

# 靜態連結 C 執行階段，乾淨的 Windows 不必另外安裝 Visual C++ 可轉散發套件。
# 指定平台會讓輸出放在 target\x86_64-pc-windows-msvc，不影響一般的 release 建置。
$platform = 'x86_64-pc-windows-msvc'
$messages = Invoke-Cargo @(
    'build', '--release', '--locked', '--target', $platform,
    '--config', "target.$platform.rustflags=['-C','target-feature=+crt-static']",
    '--message-format=json-render-diagnostics')
$executable = @($messages | ConvertFrom-Json | Where-Object {
        $_.reason -ceq 'compiler-artifact' -and $_.target.name -ceq 'folderhelm' -and $_.target.kind -ccontains 'bin'
    } | ForEach-Object { $_.executable })
if ($executable.Count -ne 1) { throw "預期一個執行檔，cargo 回報 $($executable.Count) 個" }

# PE 標頭：0x3C 是標頭位置，其後第 4 位元組起是處理器類型，0x8664 為 x64。
$stream = [IO.File]::OpenRead($executable[0])
try {
    $reader = New-Object IO.BinaryReader $stream
    $stream.Position = 0x3C
    $stream.Position = $reader.ReadUInt32()
    if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) { throw '建置結果不是 x64 執行檔' }
}
finally { $stream.Dispose() }
# 環境變數 RUSTFLAGS 會蓋過上面的設定，因此直接檢查成品。
$content = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($executable[0]))
if ($content -match '(?i)(vcruntime|msvcp)\d+(_\d)?\.dll') { throw "執行檔仍需要 $($Matches[0])，請清除 RUSTFLAGS 後重試" }

$null = New-FolderHelmPackage -Payload $executable[0] -Version $version -Destination $destination
& (Join-Path $PSScriptRoot 'verify.ps1') -Path $destination -Version $version -Payload $executable[0]

# 另外顯示候選指紋，不加入上面的輸出，也不寫入任何檔案。
try {
    $candidate = & (Join-Path $PSScriptRoot 'assistant-fingerprint.ps1') -Path $destination -Version $version -Payload $executable[0]
}
catch {
    # 剛檢查過的檔案已被更動，不留下可能有問題的成品。
    Remove-Item -LiteralPath $destination
    throw
}
Write-Host '候選指紋（尚未審核，發布後依 README「舊版指紋」處理）：'
Write-Host ($candidate | Format-List | Out-String).Trim()
