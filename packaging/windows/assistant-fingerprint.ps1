<#
.SYNOPSIS
產出一個版本的候選指紋，供發布方審核後加入 src\update\cleanup\history.rs。只讀取，不寫入任何清單。
.DESCRIPTION
指紋取自通過 verify.ps1 檢查的 MSI 所內嵌的同一份執行檔。從檢查前到取值後都鎖住 MSI 與執行檔，期間不能改寫、改名或換掉。
檢查未通過時不會產出任何指紋。
.EXAMPLE
.\packaging\windows\assistant-fingerprint.ps1 -Path target\packaging\FolderHelm-0.1.1-x64.msi -Version 0.1.1 -Payload target\x86_64-pc-windows-msvc\release\folderhelm.exe

在專案根目錄執行。發布後應以從發行頁下載的 MSI 再執行一次。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Path,
    [Parameter(Mandatory)][string]$Version,
    # 打包時的原始執行檔。重新建置的內容不同，會被拒絕。
    [Parameter(Mandatory)][string]$Payload
)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'

$Path = (Resolve-Path -LiteralPath $Path).ProviderPath
$Payload = (Resolve-Path -LiteralPath $Payload).ProviderPath

function Get-StreamHash([IO.Stream]$Stream) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $Stream.Position = 0
        -join ($sha.ComputeHash($Stream) | ForEach-Object { $_.ToString('x2') })
    }
    finally { $sha.Dispose() }
}

$package = $null
$program = $null
try {
    # 只允許別人讀取。已有人開著準備寫入時，這裡就會失敗。
    $package = [IO.File]::Open($Path, 'Open', 'Read', 'Read')
    $program = [IO.File]::Open($Payload, 'Open', 'Read', 'Read')
    $verified = @(& (Join-Path $PSScriptRoot 'verify.ps1') -Path $Path -Version $Version -Payload $Payload)
    if ($verified.Count -ne 1) { throw 'MSI 檢查沒有回報唯一的結果' }

    # 由鎖住的同一個檔案取值，並與檢查時的結果互相核對。
    $candidate = [pscustomobject]@{
        Product = 'FolderHelm'
        Target = 'windows-x86_64'
        Version = $Version
        Size = $program.Length
        SHA256 = Get-StreamHash $program
        PackageSize = $package.Length
        PackageSHA256 = Get-StreamHash $package
    }
    if ($candidate.SHA256 -cne $verified[0].PayloadSHA256 -or $candidate.PackageSHA256 -cne $verified[0].SHA256 -or
        $candidate.PackageSize -ne $verified[0].Size) {
        throw '取得的指紋與 MSI 檢查的結果不同'
    }
    $candidate
}
finally {
    if ($program) { $program.Dispose() }
    if ($package) { $package.Dispose() }
}
