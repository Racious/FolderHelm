# 隔離實裝驗收的判斷規則。只有函式，載入時不做任何事；由 run.ps1、user.ps1 與 test.ps1 共用。
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'

$OldVersion = '0.1.0'
$NewVersion = '0.1.1'
$UpgradeCode = '{3C13EFFA-8184-4503-BB56-F4DB6BA31CFA}'
$MainComponent = '{26168EA0-AEC5-4C03-9E6B-397DC526D647}'
$MarkerName = 'folderhelm-acceptance-failure.bin'
# 執行機暫存資料夾的歸屬標記。
$OwnerName = 'owner.txt'
# 與 tables\LaunchCondition.idt 相同。紀錄中出現這段文字，才能證明是本套件自己拒絕的。
$AllUsersRefusal = 'FolderHelm 只能安裝給目前的使用者，請不要指定 ALLUSERS。'
$DowngradeRefusal = '已安裝較新的 FolderHelm，不能改裝舊版。'
# 每一步的名稱、順序與唯一可接受的退出碼。
$ExpectedSteps = @(
    'all-users=1603', 'install-old=0', 'failed-upgrade=1603', 'upgrade=0',
    'downgrade=1603', 'same-version=1638', 'uninstall=0')

function Assert-That([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }

# 路徑本身是否存在，不跟隨連結。讀不到時拋出錯誤，不當成不存在。
function Test-Present([string]$Path) {
    try { $null = [IO.File]::GetAttributes($Path) }
    catch [IO.FileNotFoundException] { return $false }
    catch [IO.DirectoryNotFoundException] { return $false }
    $true
}

# 檔案已存在時失敗，絕不覆寫。
function New-File([string]$Path, [string]$Text) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
    $stream = [IO.File]::Open($Path, 'CreateNew', 'Write', 'None')
    try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
}

# 建立資料夾並留下歸屬標記。正常返回才代表資料夾屬於本次；同名項目已存在時失敗，而且不更動它。
function New-OwnedFolder([string]$Path, [string]$Tag) {
    Assert-That (-not (Test-Present $Path)) '暫存資料夾已經存在'
    $null = New-Item -ItemType Directory -Path $Path
    New-File (Join-Path $Path $OwnerName) $Tag
    Assert-That (@([IO.Directory]::GetFileSystemEntries($Path)).Count -eq 1) '暫存資料夾含有不屬於本次的內容'
}

# 逐層移除。遇到連結時只移除連結本身，不進入它的目標。
# 不用內建的遞迴刪除：.NET Framework 遇到資料夾連結時會中途失敗。
function Remove-Tree([string]$Path) {
    foreach ($entry in [IO.Directory]::GetFileSystemEntries($Path)) {
        $attributes = [IO.File]::GetAttributes($entry)
        if (($attributes -band [IO.FileAttributes]::Directory) -eq 0) { [IO.File]::Delete($entry) }
        elseif (($attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { [IO.Directory]::Delete($entry) }
        else { Remove-Tree $entry }
    }
    [IO.Directory]::Delete($Path)
}

# 只移除 New-OwnedFolder 建立、而且標記仍相符的資料夾。被換成連結或標記不符時不刪除。
function Remove-OwnedFolder([string]$Path, [string]$Parent, [string]$Tag) {
    $full = [IO.Path]::GetFullPath($Path)
    Assert-That ((Split-Path -Parent $full) -eq [IO.Path]::GetFullPath($Parent).TrimEnd('\')) '暫存資料夾不在預期的位置，不移除'
    Assert-That ((Split-Path -Leaf $full) -cmatch '\Afha-[0-9a-f]{8}\z') '暫存資料夾的名稱不符，不移除'
    Assert-That (([IO.File]::GetAttributes($full) -band ([IO.FileAttributes]'Directory, ReparsePoint')) -eq [IO.FileAttributes]::Directory) '暫存資料夾已被換成連結或檔案，不移除'
    $owner = Join-Path $full $OwnerName
    Assert-That (([IO.File]::GetAttributes($owner) -band [IO.FileAttributes]::ReparsePoint) -eq 0 -and [IO.File]::ReadAllText($owner) -ceq $Tag) '暫存資料夾的歸屬標記不符，不移除'
    Remove-Tree $full
    Assert-That (-not (Test-Present $full)) '暫存資料夾沒有移除'
}

# 設定檔必須是使用者資料夾正下方、以測試帳號命名的實際資料夾。
function Assert-ProfileFolder([string]$Folder, [string]$Profiles, [string]$Name) {
    $full = [IO.Path]::GetFullPath($Folder)
    Assert-That ((Split-Path -Parent $full) -eq [IO.Path]::GetFullPath($Profiles).TrimEnd('\')) '設定檔不在使用者資料夾，不移除'
    Assert-That ((Split-Path -Leaf $full) -match "\A$([regex]::Escape($Name))(\..+)?\z") '設定檔不屬於測試帳號，不移除'
    if (Test-Present $full) {
        Assert-That (([IO.File]::GetAttributes($full) -band [IO.FileAttributes]::ReparsePoint) -eq 0) '設定檔已被換成連結，不移除'
    }
}

# 只允許 GitHub 代管的一次性執行機，由儲存庫擁有者在 main 手動啟動。
function Assert-Runner($Facts) {
    $required = [ordered]@{
        GITHUB_ACTIONS = 'true'
        GITHUB_SERVER_URL = 'https://github.com'
        GITHUB_REPOSITORY = 'Racious/FolderHelm'
        GITHUB_REF = 'refs/heads/main'
        GITHUB_EVENT_NAME = 'workflow_dispatch'
        GITHUB_WORKFLOW_REF = 'Racious/FolderHelm/.github/workflows/installer-acceptance.yml@refs/heads/main'
        RUNNER_ENVIRONMENT = 'github-hosted'
        RUNNER_OS = 'Windows'
        RUNNER_ARCH = 'X64'
        ImageOS = 'win22'
    }
    foreach ($name in $required.Keys) {
        Assert-That ($Facts[$name] -ceq $required[$name]) "拒絕執行：$name 不是 $($required[$name])"
    }
    # 環境變數可以自行設定，因此另外核對系統與原始碼。
    Assert-That ($Facts['Build'] -eq 20348 -and $Facts['IsServer'] -eq $true) '拒絕執行：不是 Windows Server 2022'
    Assert-That ($Facts['IsAdministrator'] -eq $true) '拒絕執行：不是執行機的管理員'
    Assert-That ($Facts['GITHUB_SHA'] -cmatch '\A[0-9a-f]{40}\z' -and $Facts['Head'] -ceq $Facts['GITHUB_SHA']) '拒絕執行：原始碼不是這次觸發的提交'
    Assert-That ($Facts['IsClean'] -eq $true) '拒絕執行：原始碼有未提交的變更'
    Assert-That ($Facts['Repository'] -and $Facts['Repository'] -eq $Facts['GITHUB_WORKSPACE']) '拒絕執行：腳本不在這次取出的原始碼中'
}

# 確認目前是剛建立的標準使用者，而且載入了它自己的設定檔。
function Assert-UserContext($Context) {
    Assert-That ($Context.Sid -cmatch '\AS-1-5-21-\d+-\d+-\d+-\d+\z' -and $Context.Sid -ceq $Context.ExpectedSid) '拒絕安裝：不是指定的測試帳號'
    Assert-That ($Context.Sid -cne $Context.AdministratorSid) '拒絕安裝：與管理員是同一個帳號'
    Assert-That ($Context.Name -cmatch '\Afha-[0-9a-f]{8}\z') '拒絕安裝：不是測試帳號的名稱'
    Assert-That ($Context.Groups -cnotcontains 'S-1-5-32-544') '拒絕安裝：屬於系統管理員群組'
    $levels = @($Context.Groups | Where-Object { $_ -cmatch '\AS-1-16-' })
    Assert-That ($levels.Count -eq 1 -and $levels[0] -ceq 'S-1-16-8192') '拒絕安裝：不是一般權限'
    Assert-That ([bool]$Context.RegisteredProfile) '拒絕安裝：找不到設定檔'
    Assert-That ((Split-Path -Leaf $Context.RegisteredProfile) -like "$($Context.Name)*") '拒絕安裝：設定檔不屬於測試帳號'
    $local = Join-Path $Context.RegisteredProfile 'AppData\Local'
    Assert-That ($Context.LocalAppData -eq $local -and $Context.LocalAppDataVariable -eq $local) '拒絕安裝：LocalAppData 不在測試帳號的設定檔'
    Assert-That ($Context.CanWriteLocalAppData -eq $true) '拒絕安裝：無法寫入自己的 LocalAppData'
    Assert-That ($Context.CanWriteKit -eq $false) '拒絕安裝：可以改寫管理員提供的檔案'
    Assert-That ($Context.CanReadWork -eq $false) '拒絕安裝：可以讀取管理員的工作資料夾'
    Assert-That (@($Context.RunnerVariables).Count -eq 0) '拒絕安裝：帶有執行機的環境變數'
}

# 四份測試包：old、new、fail（new 加上注入的失敗）與 same（new 重新打包）。
function Assert-Fixtures($Fixtures) {
    foreach ($name in 'old', 'new', 'fail', 'same') {
        $item = $Fixtures.$name
        $version = if ($name -ceq 'old') { $OldVersion } else { $NewVersion }
        Assert-That ($item.Name -ceq 'FolderHelm' -and $item.Version -ceq $version) "測試包 $name 的產品或版本不符"
        Assert-That ($item.UpgradeCode -ceq $UpgradeCode) "測試包 $name 的 UpgradeCode 不符"
        Assert-That ($item.ProductCode -cmatch '\A\{[0-9A-F-]{36}\}\z') "測試包 $name 的 ProductCode 不符"
        Assert-That ($item.Sha256 -cmatch '\A[0-9a-f]{64}\z' -and $item.ExeSha256 -cmatch '\A[0-9a-f]{64}\z') "測試包 $name 沒有雜湊"
        Assert-That ($item.InjectsFailure -eq ($name -ceq 'fail')) "測試包 $name 的失敗注入不符"
    }
    Assert-That ($Fixtures.old.ProductCode -cne $Fixtures.new.ProductCode) '兩版的 ProductCode 相同'
    Assert-That ($Fixtures.old.ExeSha256 -cne $Fixtures.new.ExeSha256) '兩版的執行檔相同'
    foreach ($name in 'fail', 'same') {
        Assert-That ($Fixtures.$name.ProductCode -ceq $Fixtures.new.ProductCode) "測試包 $name 與新版不是同一個產品"
        Assert-That ($Fixtures.$name.ExeSha256 -ceq $Fixtures.new.ExeSha256) "測試包 $name 的執行檔與新版不同"
    }
    foreach ($field in 'PackageCode', 'Sha256') {
        $values = @('old', 'new', 'fail', 'same' | ForEach-Object { $Fixtures.$_.$field } | Sort-Object -Unique)
        Assert-That ($values.Count -eq 4) "測試包的 $field 重複"
    }
}

# 只改 folderhelm 自己的版本。同時適用於 Cargo.toml 與 Cargo.lock。
function Set-ManifestVersion([string]$Text, [string]$Version) {
    $pattern = '(?m)^(name = "folderhelm"\r?\nversion = ")[0-9.]+(")'
    Assert-That ([regex]::Matches($Text, $pattern).Count -eq 1) '找不到唯一的 folderhelm 版本'
    [regex]::Replace($Text, $pattern, "`${1}$Version`${2}")
}

# 複製一份套件，讓它在放入新檔之後失敗。需要先載入 FolderHelm.Msi.psm1。
function New-FailingPackage([string]$Source, [string]$Destination) {
    Copy-Item -LiteralPath $Source -Destination $Destination
    # 先保存當時安裝位置的執行檔，證明已在交易中換成新版，再以 1 結束。
    $command = '"[System64Folder]cmd.exe" /d /c copy /b /y "[#FolderHelmExe]" "[LocalAppDataFolder]' + $MarkerName + '" & exit 1'
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenForEdit($Destination)
    try {
        $database.Execute('CREATE TABLE `CustomAction` (`Action` CHAR(72) NOT NULL, `Type` SHORT NOT NULL, `Source` CHAR(72), `Target` CHAR(255) PRIMARY KEY `Action`)')
        # 34：執行命令列；1024：排入交易，以安裝者的權限執行。
        $database.Execute("INSERT INTO ``CustomAction`` (``Action``, ``Type``, ``Source``, ``Target``) VALUES ('FailAcceptance', $(34 + 1024), 'LocalAppDataFolder', '$command')")
        $database.Execute("INSERT INTO ``InstallExecuteSequence`` (``Action``, ``Sequence``) VALUES ('FailAcceptance', 4001)")
        $database.SetSummary(9, [guid]::NewGuid().ToString('B').ToUpperInvariant())
        $database.Commit()
    }
    finally { $database.Dispose() }
}

# 目前狀態必須是乾淨，或恰好安裝了指定的測試包。兩種情況下哨兵都不可改變。
function Assert-State([string]$When, $State, $Installed, [string[]]$Sentinels) {
    Assert-That ($State.MachineEntries -eq 0) "$When：出現所有使用者的安裝紀錄"
    Assert-That (($State.Sentinels -join '|') -ceq ($Sentinels -join '|')) "$When：偏好或使用者檔案被更動"
    # 布林值一律明確比對：沒有取得的值不能當成「沒有」。
    Assert-That ($State.HasMarker -eq $false) "$When：留有失敗注入的證據"
    if ($null -eq $Installed) {
        Assert-That (@($State.Products).Count -eq 0 -and @($State.Entries).Count -eq 0) "$When：還有安裝紀錄"
        Assert-That ($State.HasFolder -eq $false -and $State.HasShortcut -eq $false -and $State.HasInstallerKey -eq $false) "$When：還有程式、捷徑或登錄項目"
        return
    }
    Assert-That (@($State.Products).Count -eq 1 -and @($State.Entries).Count -eq 1) "$When：安裝紀錄不是恰好一筆"
    $product = @($State.Products)[0]
    $entry = @($State.Entries)[0]
    Assert-That ($product.Code -ceq $Installed.ProductCode -and $entry.Code -ceq $Installed.ProductCode) "$When：安裝的不是預期的產品"
    Assert-That ($product.Version -ceq $Installed.Version -and $entry.Version -ceq $Installed.Version) "$When：安裝紀錄的版本不符"
    Assert-That ($product.IsPerUser -eq $true) "$When：不是只給目前使用者的安裝"
    Assert-That ($product.ExePath -eq $State.ExpectedExe) "$When：安裝紀錄的位置不符"
    Assert-That ((@($State.Files) -join '|') -eq 'folderhelm.exe') "$When：安裝資料夾的內容不符"
    Assert-That ($State.ExeSha256 -ceq $Installed.ExeSha256) "$When：執行檔的雜湊不符"
    Assert-That ($State.HasShortcut -eq $true) "$When：缺少捷徑"
    Assert-That ($State.ExpectedExe -and $State.ShortcutTarget -eq $State.ExpectedExe) "$When：捷徑的目標不符"
    Assert-That ($State.HasInstallerKey -eq $true) "$When：缺少安裝程式的登錄項目"
}

# 依序執行驗收。所有動作都由 $Driver 提供，因此可以完全模擬。每完成一步就加入 $Steps。
function Invoke-Acceptance($Fixtures, [hashtable]$Driver, $Steps) {
    Assert-Fixtures $Fixtures
    # 先確認什麼都沒有，連哨兵也不存在，才寫入任何檔案。之後出現的安裝才能視為本次造成。
    Assert-State '起點' (& $Driver.State) $null @('', '')
    & $Driver.Prepare
    $start = & $Driver.State
    $sentinels = @($start.Sentinels)
    Assert-That ($sentinels.Count -eq 2 -and @($sentinels | Where-Object { $_ -cnotmatch '\A[0-9a-f]{64}\z' }).Count -eq 0) '準備：哨兵沒有建立'
    Assert-State '準備' $start $null $sentinels

    $run = {
        param([string]$Name, [int]$Expected, $Result, $Installed, [string]$Refusal)
        Assert-That (-not $Result.TimedOut) "$Name：安裝程式逾時"
        Assert-That ($Result.ExitCode -ne 1625) "$Name：系統政策禁止安裝（1625）"
        Assert-That ($Result.ExitCode -notin 1641, 3010) "$Name：要求重新開機（$($Result.ExitCode)）"
        Assert-That ($Result.ExitCode -eq $Expected) "$Name：退出碼是 $($Result.ExitCode)，預期 $Expected"
        if ($Refusal) { Assert-That ($Result.Log.Contains($Refusal)) "$Name：紀錄中沒有本套件的拒絕說明" }
        $evidence = ''
        if ($Name -ceq 'failed-upgrade') {
            # 在檢查狀態之前取走證據。
            $evidence = [string](& $Driver.TakeMarker)
            Assert-That ($evidence -ceq $Fixtures.new.ExeSha256) "$Name：無法證明失敗前已換成新版"
        }
        $state = & $Driver.State
        Assert-State $Name $state $Installed $sentinels
        $Steps.Add([pscustomobject]@{
                Name = $Name
                ExitCode = $Result.ExitCode
                Seconds = $Result.Seconds
                Installed = @($state.Products).Count
                Version = if ($Installed) { $Installed.Version } else { '' }
                ExeSha256 = $state.ExeSha256
                Refusal = $Refusal
                ReplacedBeforeFailure = $evidence
            })
    }
    & $run 'all-users' 1603 (& $Driver.Install 'old' 'ALLUSERS=1') $null $AllUsersRefusal
    & $run 'install-old' 0 (& $Driver.Install 'old' '') $Fixtures.old ''
    & $run 'failed-upgrade' 1603 (& $Driver.Install 'fail' '') $Fixtures.old ''
    Assert-That (& $Driver.MakeExeLookModified) 'upgrade：無法把執行檔的修改時間設為晚於建立時間'
    & $run 'upgrade' 0 (& $Driver.Install 'new' '') $Fixtures.new ''
    & $run 'downgrade' 1603 (& $Driver.Install 'old' '') $Fixtures.new $DowngradeRefusal
    & $run 'same-version' 1638 (& $Driver.Install 'same' '') $Fixtures.new ''
    & $run 'uninstall' 0 (& $Driver.Uninstall $Fixtures.new.ProductCode) $null ''
}

# 管理員端只依這裡的規則判定通過，不採信測試帳號自己的結論。
function Assert-Report($Report, $Fixtures, [string]$ExpectedLocalAppData) {
    Assert-That ($Report.Error -ceq '') "驗收失敗：$($Report.Error)"
    Assert-That ($Report.IsSettled -eq $true) '驗收失敗：還有安裝程式沒有結束'
    Assert-That ($ExpectedLocalAppData -and $Report.LocalAppData -eq $ExpectedLocalAppData) '驗收失敗：不是在測試帳號的設定檔執行'
    $actual = @($Report.Steps | ForEach-Object { "$($_.Name)=$($_.ExitCode)" })
    Assert-That (($actual -join '|') -ceq ($ExpectedSteps -join '|')) "驗收失敗：步驟不完整（$($actual -join '、')）"
    foreach ($step in $Report.Steps) {
        $installed = switch ($step.Name) {
            { $_ -in 'install-old', 'failed-upgrade' } { $Fixtures.old; break }
            { $_ -in 'upgrade', 'downgrade', 'same-version' } { $Fixtures.new; break }
            default { $null }
        }
        $count, $version, $hash = if ($installed) { 1, $installed.Version, $installed.ExeSha256 } else { 0, '', '' }
        Assert-That ($step.Installed -eq $count -and $step.Version -ceq $version -and $step.ExeSha256 -ceq $hash) "驗收失敗：$($step.Name) 的證據不符"
        $proof = if ($step.Name -ceq 'failed-upgrade') { $Fixtures.new.ExeSha256 } else { '' }
        Assert-That ($step.ReplacedBeforeFailure -ceq $proof) "驗收失敗：$($step.Name) 的交易證據不符"
    }
}

# 只挑出判斷失敗原因需要的行，並移除帳號與路徑。不輸出完整紀錄。
function Select-LogEvidence([string]$Log, [string]$ProfilePath, [string]$UserName) {
    $lines = @($Log -split '\r?\n' | Where-Object { $_ -match 'MainEngineThread is returning|Return value 3|Note: 1: \d{4}|Error \d{4}|Product: FolderHelm' } |
            Select-Object -Last 15)
    foreach ($line in $lines) {
        $line = $line -replace [regex]::Escape($ProfilePath), '%USERPROFILE%' -replace [regex]::Escape($UserName), '<測試帳號>' -replace 'S-1-5-21[-\d]+', '<SID>'
        if ($line.Length -gt 200) { $line.Substring(0, 200) } else { $line }
    }
}
