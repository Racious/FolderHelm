<#
.SYNOPSIS
發行用的套件：由乾淨的原始碼建置，或核對交接後的同一份套件。不簽署、不連線，也不安裝。
.DESCRIPTION
-BuildTo 執行 build.ps1，把 MSI 與打包時的執行檔放進新的資料夾，並交出兩者的長度與 SHA-256。
-Package 核對 MSI 與執行檔就是建置時的那一份。兩種用法都會顯示候選指紋，但不寫入正式的指紋清單。
由 .github\workflows\release.yml 執行，見 README「發行」。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory, ParameterSetName = 'Build')][string]$BuildTo,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$Package,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$Payload,
    # 建置時交出的數值，不可取自與套件一起傳遞的檔案。
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$Size,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$SHA256,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$PayloadSize,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$PayloadSHA256
)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')
$repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).ProviderPath

if ($Tag -cnotmatch '\Av') { throw 'tag 必須是 v 加上三段版本' }
$version = $Tag.Substring(1)
$name = Get-PackageFileName $version   # 拒絕無效版本

function Assert-CleanSource([string]$When) {
    $status = @(& git -C $repository status --porcelain --untracked-files=all)
    if ($LASTEXITCODE -ne 0) { throw '無法讀取原始碼的狀態' }
    if ($status.Count) { throw "${When}原始碼有變更：$($status -join '、')" }
}

if ($PSCmdlet.ParameterSetName -ceq 'Build') {
    if (Test-Path -LiteralPath $BuildTo) { throw '輸出資料夾已存在' }
    Assert-CleanSource '建置前'
    $built = @(& (Join-Path $PSScriptRoot 'build.ps1'))
    if ($built.Count -ne 1 -or $built[0].Version -cne $version) { throw "建置的結果不是唯一的 $version" }
    Assert-CleanSource '建置後'
    $metadata = Invoke-Cargo @('metadata', '--locked', '--no-deps', '--format-version', '1') | ConvertFrom-Json
    $source = Join-Path $metadata.target_directory 'x86_64-pc-windows-msvc\release\folderhelm.exe'
    $null = New-Item -ItemType Directory -Path $BuildTo
    $Package = Join-Path $BuildTo $name
    $Payload = Join-Path $BuildTo 'folderhelm.exe'
    Copy-Item -LiteralPath $built[0].Path -Destination $Package
    Copy-Item -LiteralPath $source -Destination $Payload
    $Size, $SHA256, $PayloadSHA256 = $built[0].Size, $built[0].SHA256, $built[0].PayloadSHA256
    $PayloadSize = (Get-Item -LiteralPath $source).Length
}

if ((Split-Path -Leaf $Package) -cne $name) { throw "套件的檔名必須是 $name" }
# 隔離驗收的測試包含有探針，不可發行。
$content = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Payload).ProviderPath))
if ($content.Contains('fha-probe')) { throw '執行檔是隔離驗收的測試版' }

$candidate = & (Join-Path $PSScriptRoot 'assistant-fingerprint.ps1') -Path $Package -Version $version -Payload $Payload
if ("$($candidate.PackageSize)" -cne $Size -or $candidate.PackageSHA256 -cne $SHA256 -or
    "$($candidate.Size)" -cne $PayloadSize -or $candidate.SHA256 -cne $PayloadSHA256) {
    throw '套件或執行檔與建置時不同'
}
if ($PSCmdlet.ParameterSetName -ceq 'Build' -and $env:GITHUB_OUTPUT) {
    $lines = "asset=$name", "size=$Size", "sha256=$SHA256", "payload_size=$PayloadSize", "payload_sha256=$PayloadSHA256"
    [IO.File]::AppendAllText($env:GITHUB_OUTPUT, ($lines -join "`n") + "`n", (New-Object Text.UTF8Encoding $false))
}
$candidate
