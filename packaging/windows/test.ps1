<#
.SYNOPSIS
以無害的文字檔測試打包與檢查。所有輸出都在 target\packaging-test，不安裝任何套件。
#>
[CmdletBinding()]
param()
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')
$verify = Join-Path $PSScriptRoot 'verify.ps1'
$build = Join-Path $PSScriptRoot 'build.ps1'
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
function Read-Rows([string]$Path, [string]$Query) {
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenReadOnly($Path)
    try { $database.Query($Query) } finally { $database.Dispose() }
}
function Find-Related([string]$Installing, [string]$Installed) {
    # 依 Upgrade 表的定義，算出安裝 $Installing 時，已安裝的 $Installed 會落入哪些屬性。
    [version]$found = Read-Rows $Installed "SELECT ``Value`` FROM ``Property`` WHERE ``Property`` = 'ProductVersion'"
    foreach ($row in Read-Rows $Installing 'SELECT `VersionMin`, `VersionMax`, `Attributes`, `ActionProperty` FROM `Upgrade`') {
        $minimum, $maximum, [int]$attributes, $property = $row.Split("`t")
        $aboveMinimum = -not $minimum -or $found -gt [version]$minimum -or (($attributes -band 256) -and $found -eq [version]$minimum)
        $belowMaximum = -not $maximum -or $found -lt [version]$maximum -or (($attributes -band 512) -and $found -eq [version]$maximum)
        if ($aboveMinimum -and $belowMaximum) { "$property/$(if ($attributes -band 2) { '只偵測' } else { '移除' })" }
    }
}

$root = New-WorkFolder (New-Item -ItemType Directory -Force -Path (Join-Path $repository 'target\packaging-test')).FullName
$folder = (New-Item -ItemType Directory -Path (Join-Path $root '含 空白 與中文')).FullName
try {
    $payloads = @{}
    foreach ($version in '0.1.1', '0.2.0') {
        $payloads[$version] = Join-Path $folder "測試內容 $version.txt"
        [IO.File]::WriteAllText($payloads[$version], "FolderHelm 打包測試 $version，不是可執行的程式。" + ('x' * 100000))
    }
    # 測試檔名刻意與正式成品不同。
    $old = Join-Path $folder '測試 0.1.1.msi'
    $new = Join-Path $folder '測試 0.2.0.msi'

    Test-Case '含空白與中文的路徑可以打包兩個版本' {
        $null = New-FolderHelmPackage -Payload $payloads['0.1.1'] -Version '0.1.1' -Destination $old
        $null = New-FolderHelmPackage -Payload $payloads['0.2.0'] -Version '0.2.0' -Destination $new
        $script:oldInfo = & $verify -Path $old -Version '0.1.1' -Payload $payloads['0.1.1']
        $script:newInfo = & $verify -Path $new -Version '0.2.0' -Payload $payloads['0.2.0']
    }
    Test-Case '兩版的產品家族與元件相同，產品與套件代碼不同' {
        foreach ($query in "SELECT ``Value`` FROM ``Property`` WHERE ``Property`` = 'UpgradeCode'",
            'SELECT `Component`, `ComponentId`, `KeyPath` FROM `Component`') {
            Assert ((Read-Rows $old $query) -join ';' -ceq ((Read-Rows $new $query) -join ';')) "兩版不同：$query"
        }
        Assert ($oldInfo.ProductCode -cne $newInfo.ProductCode) 'ProductCode 相同'
        Assert ($oldInfo.PackageCode -cne $newInfo.PackageCode) 'PackageCode 相同'
    }
    Test-Case '升級移除舊版，降版與同版只偵測並拒絕' {
        Assert ((Find-Related $new $old) -join ',' -ceq 'OLDERFOUND/移除') '升級規則不符'
        Assert ((Find-Related $old $new) -join ',' -ceq 'NEWERFOUND/只偵測') '降版規則不符'
        Assert ((Find-Related $old $old) -join ',' -ceq 'SAMEFOUND/只偵測') '同版規則不符'
    }
    Test-Case 'ProductCode 只由版本決定' {
        # 固定值由 Node.js 另行計算。
        Assert ((Get-ProductCode '0.1.0') -ceq '{F8E64E5D-8058-8DA0-AB29-B5309116E4FE}') 'ProductCode 的算法已改變'
        $rebuilt = Join-Path $folder 'rebuilt.msi'
        $null = New-FolderHelmPackage -Payload $payloads['0.1.1'] -Version '0.1.1' -Destination $rebuilt
        $info = & $verify -Path $rebuilt -Version '0.1.1' -Payload $payloads['0.1.1']
        Assert ($info.ProductCode -ceq $oldInfo.ProductCode) '同版的 ProductCode 不同'
        Assert ($info.PackageCode -cne $oldInfo.PackageCode) '重新打包沿用了 PackageCode'
    }
    Test-Case '版本格式與上限' {
        Assert ((Get-PackageFileName '255.255.65535') -ceq 'FolderHelm-255.255.65535-x64.msi') '上限值應該有效'
        foreach ($version in '', '0.1', '0.1.0.0', '01.0.0', 'v0.1.0', '0.1.0-rc1', '+1.0.0', '1.0.0 ', "1.0.0`n", '１.0.0',
            '256.0.0', '0.256.0', '0.0.65536', '0.0.99999999999999999999', '..\0.1.0') {
            Assert-Fails '有效的三段數字|超過 MSI 上限|空字串|empty string' { Get-PackageFileName $version }
        }
    }
    Test-Case '打包失敗時不留下舊成品或暫存檔' {
        $target = Join-Path $folder 'failed.msi'
        $empty = Join-Path $folder 'empty.txt'
        [IO.File]::WriteAllText($empty, '')
        foreach ($case in @((Join-Path $folder 'missing.exe'), '0.1.1', '找不到'), @($empty, '0.1.1', '大小'),
            @($payloads['0.1.1'], '0.1.65536', '超過')) {
            [IO.File]::WriteAllText($target, '舊成品')
            Assert-Fails $case[2] { New-FolderHelmPackage -Payload $case[0] -Version $case[1] -Destination $target }
            Assert (-not (Test-Path -LiteralPath $target)) '留下了舊成品'
        }
        Assert (-not (Get-ChildItem -LiteralPath $folder -Filter 'work-*')) '留下了暫存資料夾'
    }
    Test-Case '正式打包在 cargo 建置失敗時移除舊成品' {
        $cargoVersion = (Invoke-Cargo @('metadata', '--locked', '--no-deps', '--format-version', '1') | ConvertFrom-Json).packages[0].version
        $stale = Join-Path $root "cargo\packaging\$(Get-PackageFileName $cargoVersion)"
        $null = New-Item -ItemType Directory -Path (Split-Path -Parent $stale)
        [IO.File]::WriteAllText($stale, '舊成品')
        $saved = $env:CARGO_TARGET_DIR, $env:RUSTC
        try {
            $env:CARGO_TARGET_DIR = Join-Path $root 'cargo'
            $env:RUSTC = Join-Path $root 'no-such-rustc.exe'
            Assert-Fails 'cargo build 失敗' { & $build }
        }
        finally { $env:CARGO_TARGET_DIR, $env:RUSTC = $saved }
        Assert (-not (Test-Path -LiteralPath $stale)) '留下了舊成品'
    }
    Test-Case '檢查程式會拒絕被改過的套件' {
        $changes = [ordered]@{
            '改為安裝給所有人' = "INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('ALLUSERS', '1')"
            '允許降版' = "UPDATE ``Upgrade`` SET ``ActionProperty`` = 'IGNORED' WHERE ``ActionProperty`` = 'NEWERFOUND'"
            '移除舊版排在交易之外' = "UPDATE ``InstallExecuteSequence`` SET ``Sequence`` = 1450 WHERE ``Action`` = 'RemoveExistingProducts'"
            '加入自訂動作' = 'CREATE TABLE `CustomAction` (`Action` CHAR(72) NOT NULL PRIMARY KEY `Action`)'
            '指向不存在的元件' = "UPDATE ``Shortcut`` SET ``Component_`` = 'Missing'"
            '宣稱其他版本' = "UPDATE ``Property`` SET ``Value`` = '0.1.2' WHERE ``Property`` = 'ProductVersion'"
        }
        foreach ($name in $changes.Keys) {
            $changed = Join-Path $folder 'changed.msi'
            Copy-Item -LiteralPath $old -Destination $changed -Force
            $database = [FolderHelm.Packaging.MsiDatabase]::OpenForEdit($changed)
            try { $database.Execute($changes[$name]); $database.Commit() } finally { $database.Dispose() }
            Assert-Fails '未通過' { & $verify -Path $changed -Version '0.1.1' -Payload $payloads['0.1.1'] }
        }
        Assert-Fails '未通過' { & $verify -Path $old -Version '0.1.1' -Payload $payloads['0.2.0'] }
        Assert-Fails '辨識安裝套件' { & $verify -Path $payloads['0.1.1'] -Version '0.1.1' -Payload $payloads['0.1.1'] }
    }
    Test-Case '欄位規則檢查會抓出不存在的元件' {
        # 上一項已比對整張表；這裡單獨確認 Windows Installer 的規則檢查確實有作用。
        $changed = Join-Path $folder 'rule.msi'
        Copy-Item -LiteralPath $old -Destination $changed
        $database = [FolderHelm.Packaging.MsiDatabase]::OpenForEdit($changed)
        try {
            Assert ($database.Validate('Shortcut').Count -eq 0) '未修改前就不合格'
            $database.Execute("UPDATE ``Shortcut`` SET ``Component_`` = 'Missing'")
            Assert ($database.Validate('Shortcut').Count -eq 1) '沒有抓到不存在的元件'
        }
        finally { $database.Dispose() }
    }
}
finally { Remove-Item -LiteralPath $root -Recurse -Force }
"全部通過：$($script:passed) 項"
