# 產生測試用的 MSI：內容是無害的文字檔，只讀寫 $Folder，不安裝任何套件。
param([Parameter(Mandatory)][string]$Folder)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot '..\..\..\..\packaging\windows\FolderHelm.Msi.psm1')

$payload = Join-Path $Folder 'payload.txt'
[IO.File]::WriteAllText($payload, 'FolderHelm install test payload 0.1.1')
$good = Join-Path $Folder 'good.msi'
$null = New-FolderHelmPackage -Payload $payload -Version '0.1.1' -Destination $good
$null = New-FolderHelmPackage -Payload $payload -Version '0.1.2' -Destination (Join-Path $Folder 'version.msi')

# 每一份只改一處。數字鍵是摘要資訊的欄位。
$changes = [ordered]@{
    'product-code' = "UPDATE ``Property`` SET ``Value`` = '{F8E64E5D-8058-8DA0-AB29-B5309116E4FE}' WHERE ``Property`` = 'ProductCode'"
    'upgrade-code' = "UPDATE ``Property`` SET ``Value`` = '{3C13EFFA-8184-4503-BB56-F4DB6BA31CFB}' WHERE ``Property`` = 'UpgradeCode'"
    'name' = "UPDATE ``Property`` SET ``Value`` = 'Other' WHERE ``Property`` = 'ProductName'"
    'all-users' = "INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('ALLUSERS', '1')"
    'component' = "UPDATE ``Component`` SET ``ComponentId`` = '{26168EA0-AEC5-4C03-9E6B-397DC526D648}' WHERE ``Component`` = 'MainExecutable'"
    'condition' = "UPDATE ``Component`` SET ``Condition`` = '0' WHERE ``Component`` = 'MainExecutable'"
    'folder' = "UPDATE ``Directory`` SET ``DefaultDir`` = 'Other' WHERE ``Directory`` = 'InstallFolder'"
    'file' = "UPDATE ``File`` SET ``FileName`` = 'other.exe' WHERE ``File`` = 'FolderHelmExe'"
    'hash' = 'DELETE FROM `MsiFileHash`'
    'x86' = @(7, 'Intel;1028')
    'elevated' = @(15, 2)
}
foreach ($name in $changes.Keys) {
    $changed = Join-Path $Folder "$name.msi"
    Copy-Item -LiteralPath $good -Destination $changed
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenForEdit($changed)
    try {
        $change = $changes[$name]
        if ($change -is [string]) { $database.Execute($change) } else { $database.SetSummary($change[0], $change[1]) }
        $database.Commit()
    }
    finally { $database.Dispose() }
}
