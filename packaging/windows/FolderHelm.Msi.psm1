# 以 Windows 內建的 Windows Installer 資料庫 API 與 makecab 產生 MSI。不安裝、不修改系統。
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'

$CodePage = 950
$CabinetName = 'FolderHelm.cab'
$FileKey = 'FolderHelmExe'
$MaxPackageSize = 512MB

if (-not ('FolderHelm.Packaging.MsiDatabase' -as [type])) {
    Add-Type -TypeDefinition ([IO.File]::ReadAllText((Join-Path $PSScriptRoot 'MsiDatabase.cs')))
}

# 與 src/update/verify/manifest.rs 相同：三段十進位數字、無前導零，且不超過 MSI 的上限。
function Assert-PackageVersion([string]$Version) {
    if ($Version -cnotmatch '\A(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\z') {
        throw "版本「$Version」不是有效的三段數字"
    }
    if ([int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255 -or [int]$Matches[3] -gt 65535) {
        throw "版本「$Version」超過 MSI 上限 255.255.65535"
    }
}

function Get-PackageFileName([string]$Version) {
    Assert-PackageVersion $Version
    "FolderHelm-$Version-x64.msi"
}

# 同一版永遠得到同一個 ProductCode，不同版必定不同。
function Get-ProductCode([string]$Version) {
    Assert-PackageVersion $Version
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $hash = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes("FolderHelm/x64/ProductCode/$Version")) }
    finally { $sha.Dispose() }
    # 依 RFC 9562 標示為自訂內容（第 8 版）的 UUID。
    $hash[6] = ($hash[6] -band 0x0F) -bor 0x80
    $hash[8] = ($hash[8] -band 0x3F) -bor 0x80
    $hex = -join ($hash[0..15] | ForEach-Object { $_.ToString('X2') })
    '{' + ($hex -replace '\A(.{8})(.{4})(.{4})(.{4})(.{12})\z', '$1-$2-$3-$4-$5') + '}'
}

# 在指定資料夾內執行系統工具並檢查退出碼。只傳相對檔名，避開工具對空白與中文路徑的限制。
function Invoke-SystemTool([string]$Folder, [string]$Name, [string[]]$Arguments) {
    Push-Location -LiteralPath $Folder
    try { $output = & (Join-Path ([Environment]::SystemDirectory) $Name) @Arguments }
    finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw "$Name 失敗（$LASTEXITCODE）：$($output -join ' ')" }
    $output
}

function Invoke-Cargo([string[]]$Arguments) {
    # cargo 輸出 UTF-8；Windows PowerShell 預設以系統編碼解讀，會弄壞中文路徑。
    $previous = [Console]::OutputEncoding
    [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
    Push-Location -LiteralPath (Join-Path $PSScriptRoot '..\..')
    try { $output = & cargo @Arguments }
    finally {
        Pop-Location
        [Console]::OutputEncoding = $previous
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo $($Arguments[0]) 失敗（$LASTEXITCODE）" }
    $output
}

function New-WorkFolder([string]$Parent) {
    $folder = Join-Path $Parent ('work-' + [guid]::NewGuid().ToString('N'))
    (New-Item -ItemType Directory -Path $folder).FullName
}

function New-Cabinet([string]$Folder) {
    $directives = @(
        '.OPTION EXPLICIT', ".Set CabinetNameTemplate=$CabinetName", '.Set DiskDirectoryTemplate=.',
        '.Set Cabinet=on', '.Set Compress=on', '.Set CompressionType=LZX', '.Set CompressionMemory=21',
        '.Set MaxDiskSize=0', '.Set InfFileName=NUL', '.Set RptFileName=NUL', "payload.bin $FileKey")
    [IO.File]::WriteAllLines((Join-Path $Folder 'cabinet.ddf'), $directives, [Text.Encoding]::ASCII)
    $null = Invoke-SystemTool $Folder 'makecab.exe' @('/V0', '/F', 'cabinet.ddf')
    Join-Path $Folder $CabinetName
}

function Import-Tables($Database, [string]$Folder, [hashtable]$Values) {
    if ($PSVersionTable.PSEdition -eq 'Core') {
        [Text.Encoding]::RegisterProvider([Text.CodePagesEncodingProvider]::Instance)
    }
    # 遇到無法以此編碼表示的字就失敗，不以問號代替。
    $encoding = [Text.Encoding]::GetEncoding($CodePage,
        [Text.EncoderFallback]::ExceptionFallback, [Text.DecoderFallback]::ExceptionFallback)
    [IO.File]::WriteAllText((Join-Path $Folder 'codepage.idt'), "`r`n`r`n$CodePage`t_ForceCodepage`r`n", $encoding)
    $Database.Import($Folder, 'codepage.idt')
    foreach ($source in Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'tables') -Filter '*.idt' | Sort-Object Name) {
        $text = [IO.File]::ReadAllText($source.FullName) -replace '\r?\n', "`r`n"
        foreach ($name in $Values.Keys) { $text = $text.Replace("{{$name}}", [string]$Values[$name]) }
        if ($text.Contains('{{')) { throw "$($source.Name) 有未填入的欄位" }
        [IO.File]::WriteAllText((Join-Path $Folder $source.Name), $text, $encoding)
        $Database.Import($Folder, $source.Name)
    }
}

function Set-Summary($Database, [string]$Version) {
    $now = [DateTime]::UtcNow
    $Database.SetSummary(1, $CodePage)
    $Database.SetSummary(2, 'Installation Database')
    $Database.SetSummary(3, "FolderHelm $Version")
    $Database.SetSummary(4, 'Racious')
    $Database.SetSummary(5, 'Installer')
    $Database.SetSummary(7, 'x64;1028')
    # PackageCode：每次打包都不同，讓安裝程式分辨內容不同的檔案。
    $Database.SetSummary(9, [guid]::NewGuid().ToString('B').ToUpperInvariant())
    $Database.SetSummary(12, $now)
    $Database.SetSummary(13, $now)
    $Database.SetSummary(14, 500)  # 需要 Windows Installer 5.0
    $Database.SetSummary(15, 10)   # 2：內含壓縮檔；8：不需要系統管理員權限
    $Database.SetSummary(18, 'FolderHelm packaging/windows')
    $Database.SetSummary(19, 2)    # 建議以唯讀開啟
}

<#
.SYNOPSIS
產生 MSI 並通過唯讀檢查後，才放到 Destination。
.DESCRIPTION
開始時就移除 Destination 的舊檔，因此失敗後不會留下可能被誤用的舊成品。
#>
function New-FolderHelmPackage([string]$Payload, [string]$Version, [string]$Destination) {
    $Destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
    if (Test-Path -LiteralPath $Destination) { Remove-Item -LiteralPath $Destination }
    Assert-PackageVersion $Version
    if (-not (Test-Path -LiteralPath $Payload -PathType Leaf)) { throw "找不到要打包的檔案：$Payload" }

    $parent = Split-Path -Parent $Destination
    New-Item -ItemType Directory -Path $parent -Force | Out-Null
    $work = New-WorkFolder $parent
    try {
        $staged = Join-Path $work 'payload.bin'
        Copy-Item -LiteralPath $Payload -Destination $staged
        $size = (Get-Item -LiteralPath $staged).Length
        if ($size -lt 1 -or $size -gt $MaxPackageSize) { throw "檔案大小 $size 不在允許範圍" }
        $hash = [FolderHelm.Packaging.MsiDatabase]::FileHash($staged)
        $cabinet = New-Cabinet $work

        $package = Join-Path $work 'package.msi'
        $database = [FolderHelm.Packaging.MsiDatabase]::Create($package)
        try {
            Import-Tables $database $work @{
                Version = $Version; ProductCode = Get-ProductCode $Version; FileSize = $size
                Hash1 = $hash[0]; Hash2 = $hash[1]; Hash3 = $hash[2]; Hash4 = $hash[3]
            }
            Set-Summary $database $Version
            $database.AddStream($CabinetName, $cabinet)
            $database.Commit()
        }
        finally { $database.Dispose() }

        & (Join-Path $PSScriptRoot 'verify.ps1') -Path $package -Version $Version -Payload $staged | Out-Null
        Move-Item -LiteralPath $package -Destination $Destination
    }
    finally { Remove-Item -LiteralPath $work -Recurse -Force }
    Get-Item -LiteralPath $Destination
}

Export-ModuleMember -Function New-FolderHelmPackage, Get-PackageFileName, Get-ProductCode, New-WorkFolder, Invoke-SystemTool, Invoke-Cargo
