<#
.SYNOPSIS
唯讀檢查 FolderHelm 的 MSI。只讀取資料庫與內嵌檔案，不開啟安裝工作階段。
.DESCRIPTION
預期內容寫在本檔，刻意不從 tables 推導，兩邊必須各自正確才會通過。
.EXAMPLE
.\packaging\windows\verify.ps1 -Path target\packaging\FolderHelm-0.1.0-x64.msi -Version 0.1.0 -Payload target\x86_64-pc-windows-msvc\release\folderhelm.exe

在專案根目錄執行。Payload 必須是 build.ps1 建置的靜態連結執行檔；一般 release 建置的 target\release\folderhelm.exe 內容不同，會被拒絕。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Path,
    [Parameter(Mandatory)][string]$Version,
    # 打包時的原始執行檔，用來比對內嵌檔案。
    [Parameter(Mandatory)][string]$Payload,
    # 另外印出每個資料表的實際內容。
    [switch]$ShowTables
)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')

$Path = (Resolve-Path -LiteralPath $Path).ProviderPath
$Payload = (Resolve-Path -LiteralPath $Payload).ProviderPath
$null = Get-PackageFileName $Version   # 拒絕無效版本
$payloadSize = (Get-Item -LiteralPath $Payload).Length
$payloadHash = [FolderHelm.Packaging.MsiDatabase]::FileHash($Payload)
$upgradeCode = '{3C13EFFA-8184-4503-BB56-F4DB6BA31CFA}'

# 每列各欄以 | 分隔。未列出的資料表一律視為錯誤，包括自訂動作、服務與檔案關聯。
$expected = [ordered]@{
    Property = @(
        'ARPHELPLINK|https://github.com/Racious/FolderHelm'
        'ARPNOMODIFY|1'
        'Manufacturer|Racious'
        "ProductCode|$(Get-ProductCode $Version)"
        'ProductLanguage|1028'
        'ProductName|FolderHelm'
        "ProductVersion|$Version"
        'REINSTALLMODE|amus'
        'SecureCustomProperties|NEWERFOUND;OLDERFOUND;SAMEFOUND'
        "UpgradeCode|$upgradeCode")
    Directory = @(
        'TARGETDIR||SourceDir'
        'LocalAppDataFolder|TARGETDIR|.'
        'ProgramsFolder|LocalAppDataFolder|Programs'
        'InstallFolder|ProgramsFolder|FOLDHELM|FolderHelm'
        'ProgramMenuFolder|TARGETDIR|.')
    Component = @(
        'MainExecutable|{26168EA0-AEC5-4C03-9E6B-397DC526D647}|InstallFolder|256||FolderHelmExe'
        'StartMenuShortcut|{E5BEAA88-E3E9-40A6-942E-F9E87C0BEF37}|ProgramMenuFolder|260||StartMenuShortcut')
    Feature = @('Main||FolderHelm||1|1||24')
    FeatureComponents = @('Main|MainExecutable', 'Main|StartMenuShortcut')
    File = @("FolderHelmExe|MainExecutable|FOLDHELM.EXE|folderhelm.exe|$payloadSize|||512|1")
    MsiFileHash = @("FolderHelmExe|0|$($payloadHash -join '|')")
    Media = @('1|1||#FolderHelm.cab||')
    Shortcut = @('StartMenuShortcut|ProgramMenuFolder|FOLDHELM|FolderHelm|StartMenuShortcut|[#FolderHelmExe]||瀏覽本機檔案||||1|InstallFolder')
    Registry = @('StartMenuShortcut|1|Software\FolderHelm\Installer|StartMenuShortcut|#1|StartMenuShortcut')
    RemoveFile = @('RemoveInstallFolder|MainExecutable||InstallFolder|2')
    # 屬性 256：含下限；2：只偵測、不移除；512：含上限。
    Upgrade = @(
        "$upgradeCode|0.0.0|$Version||256||OLDERFOUND"
        "$upgradeCode|$Version|$Version||770||SAMEFOUND"
        "$upgradeCode|$Version|||2||NEWERFOUND")
    LaunchCondition = @(
        'Installed OR NOT ALLUSERS|FolderHelm 只能安裝給目前的使用者，請不要指定 ALLUSERS。'
        'Installed OR NOT NEWERFOUND|已安裝較新的 FolderHelm，不能改裝舊版。'
        'Installed OR NOT SAMEFOUND|已安裝相同版本的 FolderHelm。如需重新安裝，請先解除安裝。')
    InstallUISequence = @(
        'FindRelatedProducts||25', 'LaunchConditions||100', 'CostInitialize||800', 'FileCost||900',
        'CostFinalize||1000', 'ExecuteAction||1300')
    # 舊版在交易開始後、任何寫入動作之前移除，失敗時一併復原。
    InstallExecuteSequence = @(
        'FindRelatedProducts||25', 'LaunchConditions||100', 'ValidateProductID||700', 'CostInitialize||800',
        'FileCost||900', 'CostFinalize||1000', 'InstallValidate||1400', 'InstallInitialize||1500',
        'RemoveExistingProducts||1501', 'ProcessComponents||1600', 'UnpublishFeatures||1800',
        'RemoveRegistryValues||2600', 'RemoveShortcuts||3200', 'RemoveFiles||3500', 'InstallFiles||4000',
        'CreateShortcuts||4500', 'WriteRegistryValues||5000', 'RegisterUser||6000', 'RegisterProduct||6100',
        'PublishFeatures||6300', 'PublishProduct||6400', 'InstallFinalize||6600')
}

$problems = New-Object Collections.Generic.List[string]
function Assert-Same([string]$Name, $Expected, $Actual) {
    $left = @($Expected) | Sort-Object -CaseSensitive
    $right = @($Actual) | Sort-Object -CaseSensitive
    if (($left -join "`n") -cne ($right -join "`n")) {
        $problems.Add("$Name 不符`n  預期：$($left -join "`n        ")`n  實際：$($right -join "`n        ")")
    }
}

[FolderHelm.Packaging.MsiDatabase]::VerifyIsPackage($Path)
$work = New-WorkFolder (Split-Path -Parent $Path)
try {
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenReadOnly($Path)
    try {
        $tables = $database.Query('SELECT `Name` FROM `_Tables`')
        Assert-Same '資料表清單' (@($expected.Keys) + '_Validation') $tables
        Assert-Same '內嵌資料流' @('FolderHelm.cab', "$([char]5)SummaryInformation") $database.Query('SELECT `Name` FROM `_Streams`')
        foreach ($table in $tables) {
            $rows = @($database.Query("SELECT * FROM ``$table``") | ForEach-Object { $_.Replace("`t", '|') })
            if ($expected.Contains($table)) { Assert-Same "資料表 $table" $expected[$table] $rows }
            foreach ($problem in $database.Validate($table)) { $problems.Add("欄位規則：$problem") }
            if ($ShowTables -and $table -ne '_Validation') { "[$table]"; $rows }
        }

        $summary = [ordered]@{}
        foreach ($id in 1, 2, 3, 4, 5, 7, 9, 14, 15, 18, 19) { $summary["$id"] = $database.GetSummary($id) }
        if ($ShowTables) { '[摘要資訊]'; $summary.GetEnumerator() | ForEach-Object { "$($_.Key)|$($_.Value)" } }
        Assert-Same '摘要：平台與語言' 'x64;1028' $summary['7']
        Assert-Same '摘要：Windows Installer 版本' '500' $summary['14']
        Assert-Same '摘要：內嵌檔案且不需提高權限' '10' $summary['15']
        Assert-Same '摘要：編碼' '950' $summary['1']
        Assert-Same '摘要：主旨' "FolderHelm $Version" $summary['3']
        if ($summary['9'] -cnotmatch '\A\{[0-9A-F]{8}(-[0-9A-F]{4}){3}-[0-9A-F]{12}\}\z') { $problems.Add('PackageCode 格式不符') }

        $database.ReadStream('FolderHelm.cab', (Join-Path $work 'embedded.cab'))
    }
    finally { $database.Dispose() }

    $null = New-Item -ItemType Directory -Path (Join-Path $work 'files')
    # 只有一個檔案時，expand 解出後會沿用壓縮檔的檔名，因此名稱要另外由清單讀取。
    $listed = Invoke-SystemTool $work 'expand.exe' @('-D', 'embedded.cab') |
        ForEach-Object { if ($_ -match '\Aembedded\.cab: (.+)\z') { $Matches[1] } }
    Assert-Same '壓縮檔內的檔案' 'FolderHelmExe' $listed
    $null = Invoke-SystemTool $work 'expand.exe' @('-F:*', 'embedded.cab', 'files')
    $extracted = @(Get-ChildItem -LiteralPath (Join-Path $work 'files') -Recurse -File)
    Assert-Same '解出的檔案數' 1 $extracted.Count
    $payloadDigest = (Get-FileHash -LiteralPath $Payload -Algorithm SHA256).Hash
    foreach ($file in $extracted) {
        Assert-Same '內嵌檔案的 SHA-256' $payloadDigest (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
    }
}
finally { Remove-Item -LiteralPath $work -Recurse -Force }

if ($problems.Count) { throw "MSI 檢查未通過：`n$($problems -join "`n")" }
[pscustomobject]@{
    Path = $Path
    Version = $Version
    ProductCode = Get-ProductCode $Version
    PackageCode = $summary['9']
    Size = (Get-Item -LiteralPath $Path).Length
    SHA256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    PayloadSHA256 = $payloadDigest.ToLowerInvariant()
}
