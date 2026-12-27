# 更新交接與清理的隔離驗收。只有函式與固定值，載入時不做任何事。
# 由 run.ps1、user.ps1、handoff-build.ps1 與 handoff-test.ps1 在載入 checks.ps1 之後使用。

# 依序執行的步驟。
$HandoffSteps = @(
    'install-old', 'bad-signature', 'tampered', 'mismatched', 'leave-before-failure', 'failed-update',
    'cleanup-old', 'leave-before-update', 'update', 'cleanup-new', 'uninstall')
$TestComment = '同源測試版，不是正式發行檔'
$PackageName = "FolderHelm-$NewVersion-x64.msi"
$DocumentNames = @('FolderHelm-update.json', 'FolderHelm-update.json.sig')
# 每份測資另外加入套件的內容。slow 與 restart 只供互動驗收。
$HandoffSets = [ordered]@{
    good = @()
    fail = @()
    'bad-signature' = @()
    tampered = @()
    mismatched = @()
    slow = @(
        'CREATE TABLE `CustomAction` (`Action` CHAR(72) NOT NULL, `Type` SHORT NOT NULL, `Source` CHAR(72), `Target` CHAR(255) PRIMARY KEY `Action`)'
        # 1058 的意義見 New-FailingPackage。等待約兩分鐘，讓人有時間按取消或中斷。
        "INSERT INTO ``CustomAction`` (``Action``, ``Type``, ``Source``, ``Target``) VALUES ('WaitAcceptance', 1058, 'LocalAppDataFolder', '`"[System64Folder]ping.exe`" -n 120 127.0.0.1')"
        "INSERT INTO ``InstallExecuteSequence`` (``Action``, ``Sequence``) VALUES ('WaitAcceptance', 4001)")
    # 要求重新開機。正式參數 /norestart 會抑制它，只回報 3010。
    restart = @("INSERT INTO ``InstallExecuteSequence`` (``Action``, ``Sequence``) VALUES ('ScheduleReboot', 6500)")
}

# ── 建置端：副本的替換 ──────────────────────────────

# 舊文字必須在檔案中恰好出現一次。
function Edit-Source([string]$Root, [string]$File, [string]$Old, [string]$New) {
    $path = Join-Path $Root $File
    $text = [IO.File]::ReadAllText($path)
    $at = $text.IndexOf($Old, [StringComparison]::Ordinal)
    Assert-That ($at -ge 0 -and $text.IndexOf($Old, $at + 1, [StringComparison]::Ordinal) -lt 0) "$File 沒有唯一的替換位置：$(($Old -split '\n')[0])"
    [IO.File]::WriteAllText($path, $text.Remove($at, $Old.Length).Insert($at, $New), (New-Object Text.UTF8Encoding $false))
}

# 除了公鑰、版本與新增的探針，副本的所有變更都在這裡。
function Get-ProbeEdits {
    $edit = { param($File, $Old, $New) [pscustomobject]@{ File = $File; Old = $Old.Replace("`r`n", "`n"); New = $New.Replace("`r`n", "`n") } }
    & $edit 'src\update\download.rs' 'const ENABLED: bool = false;' 'const ENABLED: bool = true;'
    & $edit 'src\update\cleanup\startup.rs' 'const ENABLED: bool = false;' 'const ENABLED: bool = true;'
    & $edit 'src\update\cleanup\startup.rs' "#[cfg(test)]`npub(in crate::update) mod tests;" @'
/// 隔離驗收專用：與 [`clean_current_user`] 相同，只有現在時間與指紋由探針提供。
pub(in crate::update) fn rehearse(now: SystemTime, wrong: bool) -> Result<Cleanup, String> {
    let clean = || {
        clean_with(&Site {
            trusted_key: TRUSTED_KEY,
            current: Version::current(),
            local_app_data: &staging::local_app_data()?,
            running: &std::env::current_exe()?,
            records: &WindowsInstaller,
            history: if wrong { history::WRONG } else { history::RELEASES },
            now: &|| now,
            paused: &|| GATE.is_paused(),
        })
    };
    clean().map_err(|reason| format!("{reason:?}"))
}

pub(in crate::update) fn knows_older() -> bool {
    !history::RELEASES.is_empty()
}

#[cfg(test)]
pub(in crate::update) mod tests;
'@.TrimEnd()
    # 只供副本的 cargo test，讓探針以既有的測試環境執行同一套清理。
    & $edit 'src\update\cleanup\startup\tests.rs' 'fn install_program(area: &Area, content: &[u8]) -> PathBuf {' @'
pub fn probe_area(
    check: impl FnOnce(&Path, &dyn Fn(SystemTime, bool) -> Result<Cleanup, String>),
) {
    let area = Area::new();
    install_program(&area, b"new program");
    leave_updater(&area, &old_program(), OLD);
    leave_package(&area, b"package");
    fs::write(area.path(&updater_name()), "unknown").unwrap();
    check(&area.root(), &|now, wrong| {
        let content = if wrong { b"other".to_vec() } else { old_program() };
        launch_knowing(&[release(OLD, &content)], &area, NEW, now)
            .map_err(|reason| format!("{reason:?}"))
    });
}

fn install_program(area: &Area, content: &[u8]) -> PathBuf {
'@.TrimEnd()
    & $edit 'src\update\cleanup\history.rs' 'pub(super) const RELEASES: &[Release] = &[];' (Get-HistoryText)
    & $edit 'src\update\http.rs' 'pub fn open(target: &Target) -> Result<Self, CheckError> {' @'
pub fn open(target: &Target) -> Result<Self, CheckError> {
        let target = &super::probe::redirect(target);
'@.TrimEnd()
    & $edit 'src\update.rs' 'pub mod preferences;' "pub mod preferences;`npub mod probe;"
    & $edit 'src\main.rs' 'use folderhelm::{cli, ui, update::install};' @'
use folderhelm::{
    cli, ui,
    update::{install, probe},
};
'@.TrimEnd()
    & $edit 'src\main.rs' @'
    if let Some(code) = install::run_if_handoff(&arguments) {
        std::process::exit(code);
    }
'@ @'
    probe::start(&arguments);
    if let Some(code) = install::run_if_handoff(&arguments) {
        probe::exit(code);
    }
    probe::run();
'@
}

# 內建的舊版指紋，以及只有雜湊不同的另一份。沒有指紋時兩份都是空的。
function Get-HistoryText($Fingerprint) {
    $entry = {
        param([string]$Hash)
        if ($Fingerprint) { "Release::new(Version::new($($Fingerprint.Version.Replace('.', ', '))), $($Fingerprint.Size), `"$Hash`")" }
    }
    $hash = if ($Fingerprint) { $Fingerprint.SHA256 } else { '' }
    # 換掉第一個字元，仍是有效的格式。
    $other = if ($hash) { $(if ($hash[0] -ceq '0') { '1' } else { '0' }) + $hash.Substring(1) } else { '' }
    "pub(super) const RELEASES: &[Release] = &[$(& $entry $hash)];`npub(super) const WRONG: &[Release] = &[$(& $entry $other)];"
}

# 複製一份套件並標示為測試版。$Logged 讓套件自己要求留下完整紀錄，不必更改政策或正式參數。
# 需要先載入 FolderHelm.Msi.psm1。
function New-TestPackage([string]$Source, [string]$Destination, [switch]$Logged, [string[]]$Queries = @()) {
    Copy-Item -LiteralPath $Source -Destination $Destination
    $database = [FolderHelm.Packaging.MsiDatabase]::OpenForEdit($Destination)
    try {
        $database.Execute("INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('ARPCOMMENTS', '$TestComment')")
        if ($Logged) { $database.Execute("INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('MsiLogging', 'voicewarmup')") }
        foreach ($query in $Queries) { $database.Execute($query) }
        $database.SetSummary(9, [guid]::NewGuid().ToString('B').ToUpperInvariant())
        $database.Commit()
    }
    finally { $database.Dispose() }
}

# 啟動簽署端並取得臨時公鑰。私鑰只在該程序的記憶體，這裡也拿不到。
function Start-Signer([string]$Tools, [string]$Sets) {
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = @(Get-Command node -CommandType Application)[0].Source
    $start.Arguments = "`"$(Join-Path $PSScriptRoot 'handoff-sign.mjs')`" --tools `"$Tools`" --sets `"$Sets`""
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.StandardOutputEncoding = New-Object Text.UTF8Encoding $false
    $process = [Diagnostics.Process]::Start($start)
    $key = $process.StandardOutput.ReadLine()
    if ($key -cnotmatch '\A[0-9a-f]{64}\z') {
        Stop-Signer ([pscustomobject]@{ Process = $process })
        throw '沒有取得臨時公鑰'
    }
    [pscustomobject]@{ Process = $process; PublicKey = $key }
}
# 測試包都放好之後才簽署。回傳每份測資的長度與檔案雜湊。
function Complete-Signer($Signer) {
    # 直接寫入位元組：Windows PowerShell 的文字寫入器可能加上 BOM。
    $line = [Text.Encoding]::ASCII.GetBytes("sign`n")
    $Signer.Process.StandardInput.BaseStream.Write($line, 0, $line.Length)
    $Signer.Process.StandardInput.BaseStream.Flush()
    $output = $Signer.Process.StandardOutput.ReadToEnd()
    $Signer.Process.WaitForExit()
    Assert-That ($Signer.Process.ExitCode -eq 0) '簽署測試包失敗'
    $output | ConvertFrom-Json
}
# 關閉輸入後，還在等待的簽署端會自行結束。
function Stop-Signer($Signer) {
    try { $Signer.Process.StandardInput.BaseStream.Dispose() } catch { Write-Verbose '簽署端已結束' }
    $null = $Signer.Process.WaitForExit(30000)
    $Signer.Process.Dispose()
}

function Assert-HandoffFixtures($Fixtures) {
    foreach ($name in 'old', 'new', 'fail', 'mismatched') {
        $item = $Fixtures.$name
        $version = if ($name -cin 'old', 'mismatched') { $OldVersion } else { $NewVersion }
        Assert-That ($item.Name -ceq 'FolderHelm' -and $item.Version -ceq $version) "測試包 $name 的產品或版本不符"
        Assert-That ($item.UpgradeCode -ceq $UpgradeCode -and $item.ProductCode -cmatch '\A\{[0-9A-F-]{36}\}\z') "測試包 $name 的代碼不符"
        Assert-That ($item.Comment -ceq $TestComment) "測試包 $name 沒有標示為測試版"
        Assert-That ($item.InjectsFailure -eq ($name -ceq 'fail')) "測試包 $name 的失敗注入不符"
        Assert-That ($item.Sha256 -cmatch '\A[0-9a-f]{64}\z' -and $item.ExeSha256 -cmatch '\A[0-9a-f]{64}\z' -and $item.Size -gt 0 -and $item.ExeSize -gt 0) "測試包 $name 沒有長度或雜湊"
    }
    Assert-That ($Fixtures.old.ProductCode -cne $Fixtures.new.ProductCode -and $Fixtures.old.ExeSha256 -cne $Fixtures.new.ExeSha256) '測試包的兩版沒有區別'
    Assert-That ($Fixtures.fail.ProductCode -ceq $Fixtures.new.ProductCode -and $Fixtures.fail.ExeSha256 -ceq $Fixtures.new.ExeSha256) '測試包 fail 與新版不同'
    $sets = @($Fixtures.Origin.PSObject.Properties | ForEach-Object { $_.Name } | Sort-Object)
    Assert-That (($sets -join '|') -ceq (@($HandoffSets.Keys | Sort-Object) -join '|')) "測試包的測資不完整：$($sets -join '、')"
    foreach ($set in $sets) {
        $files = @($Fixtures.Origin.$set.Files.PSObject.Properties | ForEach-Object { $_.Name } | Sort-Object)
        Assert-That (($files -join '|') -ceq (@($DocumentNames + $PackageName | Sort-Object) -join '|')) "測試包 $set 的檔案不完整"
    }
    foreach ($pair in @('good', 'new'), @('fail', 'fail'), @('mismatched', 'mismatched')) {
        Assert-That ($Fixtures.Origin.($pair[0]).Files.$PackageName -ceq $Fixtures.($pair[1]).Sha256) "測試包 $($pair[0]) 的雜湊不符"
    }
    Assert-That ($Fixtures.PublicKey -cmatch '\A[0-9a-f]{64}\z' -and $Fixtures.ProductionKey -cmatch '\A[0-9a-f]{64}\z' -and $Fixtures.PublicKey -cne $Fixtures.ProductionKey) '測試包使用了正式公鑰'
}

# ── 判斷規則：使用者端與管理員端共用 ──────────────────

function Get-Events($Launch, [string]$Name) { @($Launch.events | Where-Object { $_.event -ceq $Name }) }

function Assert-Launch([string]$When, $Launch, [string]$Role, $Fixture, [string]$Folder) {
    Assert-That ($Launch.role -ceq $Role) "$When：程序的順序不符（$($Launch.role)）"
    Assert-That ($Launch.version -ceq $Fixture.Version -and $Launch.sha256 -ceq $Fixture.ExeSha256) "$When：執行的不是預期的版本"
    $leaf = if ($Role -ceq 'helper') { 'FolderHelm-updater-[0-9a-f]{32}\.exe' } else { 'folderhelm\.exe' }
    Assert-That ((Split-Path -Parent $Launch.exe) -eq $Folder -and (Split-Path -Leaf $Launch.exe) -match "\A$leaf\z") "$When：程式不在預期的位置"
    Assert-That ($Launch.pid -gt 0 -and $Launch.time -gt 0) "$When：缺少程序的識別"
    $exits = @(Get-Events $Launch 'exit')
    Assert-That ($exits.Count -eq 1 -and $exits[0].code -eq 0) "$When：程序沒有正常結束"
    Assert-That (@(Get-Events $Launch 'error').Count -eq 0) "$When：探針回報錯誤"
}

# 正式的安裝參數。直接的證據是交接程序啟動的命令；套件自己的紀錄則證明是否生效。
# 有任何相反或混雜的證據就失敗；沒有證據、證據不完整或看不懂時，回報「待驗」，不當成已證實。
function Get-ParameterEvidence([string]$When, $Seen, [string]$Updates) {
    # 系統的安裝程式。test.ps1 限制它的完整檔名只能出現在 user.ps1；這裡只比對，不執行。
    $installer = Join-Path ([Environment]::SystemDirectory) ('msi{0}.exe' -f 'exec')
    $commands = @($Seen.Commands)
    Assert-That ($commands.Count -le 1) "$When：啟動了 $($commands.Count) 個安裝程式"
    $isProven = $false
    foreach ($command in $commands) {
        $helper = @($Seen.Launches | Where-Object { $_.role -ceq 'helper' })
        Assert-That ($helper.Count -eq 1 -and $command.Parent -eq $helper[0].pid) "$When：安裝程式不是由交接程序啟動"
        Assert-That ($command.Name -eq (Split-Path -Leaf $installer)) "$When：啟動的不是系統的安裝程式（$($command.Name)）"
        Assert-That (-not $command.Path -or $command.Path -eq $installer) "$When：啟動的不是系統的安裝程式"
        if ($command.Line) {
            $isExpected = $command.Line -cmatch '\A"([^"]+)" /i "([^"]+)\\(FolderHelm-0\.1\.1-x64-[0-9a-f]{32}\.msi)" /passive /norestart MSIRESTARTMANAGERCONTROL=Disable\z'
            Assert-That ($isExpected -and $Matches[1] -eq $installer -and $Matches[2] -eq $Updates) "$When：安裝程式的參數不符"
        }
        $isProven = [bool]$command.Path -and [bool]$command.Line
    }
    $log = @($Seen.Logs)[0]
    $facts = Get-LogFacts $When @($log.Lines)
    # 摘錄放不下的部分可能有相反的證據。
    Assert-That ($log.Omitted -eq 0) "$When：安裝紀錄有 $($log.Omitted) 行沒有核對"
    $isComplete = $log.IsComplete -eq $true
    [pscustomobject]@{
        Arguments = if ($isProven) { '已證實' } else { '待驗' }
        RestartManager = if ($isComplete -and $facts.IsDisabled -and -not $facts.IsUnclear) { '已證實停用' } else { '待驗' }
        NoRestart = if ($isComplete -and $facts.IsQuiet -and -not $facts.IsUnclear) { '已證實' } else { '待驗' }
    }
}

# 逐行判讀 Select-InstallerLines 的摘錄。格式取自 Windows Installer 固定的英文紀錄文字。
function Get-LogFacts([string]$When, [string[]]$Lines) {
    $expected = @{ MSIRESTARTMANAGERCONTROL = 'Disable'; REBOOT = 'ReallySuppress' }
    $facts = @{ IsDisabled = $false; IsQuiet = $false; IsUnclear = $false }
    foreach ($line in $Lines) {
        if ($line -match '\ARESTART MANAGER:') {
            # 其他訊息都代表重新啟動管理員啟用過，或因別的原因才停用。
            Assert-That ($line -ceq 'RESTART MANAGER: Disabled by MSIRESTARTMANAGERCONTROL property; Windows Installer will use the built-in FilesInUse functionality.') "$When：重新啟動管理員沒有因參數停用"
            $facts.IsDisabled = $true
            continue
        }
        # 一行可能有多個值：修改前後，或同一個命令重複指定。
        $values = @()
        if ($line -cmatch '\AProperty\([A-Z]\): (REBOOT|MSIRESTARTMANAGERCONTROL) = (.*)\z') { $values += , @($Matches[1], $Matches[2]) }
        elseif ($line -cmatch "\APROPERTY CHANGE: Adding (REBOOT|MSIRESTARTMANAGERCONTROL) property\. Its value is '(.*)'\.\z") { $values += , @($Matches[1], $Matches[2]) }
        elseif ($line -cmatch "\APROPERTY CHANGE: Modifying (REBOOT|MSIRESTARTMANAGERCONTROL) property\. Its current value is '(.*)'\. Its new value: '(.*)'\.\z") {
            $values += , @($Matches[1], $Matches[2])
            $values += , @($Matches[1], $Matches[3])
        }
        elseif ($line -cmatch '\ACommand Line:( (REBOOT|MSIRESTARTMANAGERCONTROL)=("[^"]*"|\S*))+\z') {
            foreach ($item in [regex]::Matches($line, ' (REBOOT|MSIRESTARTMANAGERCONTROL)=("[^"]*"|\S*)')) { $values += , @($item.Groups[1].Value, $item.Groups[2].Value.Trim('"')) }
        }
        elseif ($line -match '\A(PROPERTY CHANGE: Deleting|Ignoring disallowed property) ') { throw "$When：安裝參數被移除或忽略" }
        else { $facts.IsUnclear = $true }
        foreach ($value in $values) { Assert-That ($value[1] -ceq $expected[$value[0]]) "$When：安裝紀錄的 $($value[0]) 有不符的值" }
        if (@($values | Where-Object { $_[0] -ceq 'REBOOT' }).Count) { $facts.IsQuiet = $true }
    }
    $facts
}

# 啟動與交接都必須由正式程式完成，而且只重開一次。
function Assert-Installation([string]$When, $Seen, $Fixtures, $Reopened, [string]$App, [string]$Updates) {
    $launches = @($Seen.Launches)
    $apps = @($launches | Where-Object { $_.role -ceq 'app' })
    Assert-That ($launches.Count -ge 2 -and @($launches | Where-Object { $_.role -ceq 'helper' }).Count -eq 1) "$When：交接程序不是恰好一個"
    Assert-That ($apps.Count -eq 2) "$When：重開次數是 $($apps.Count - 1)，預期 1"
    $first, $helper, $last = $launches
    Assert-Launch $When $first 'app' $Fixtures.old $App
    Assert-Launch $When $helper 'helper' $Fixtures.old $Updates
    Assert-Launch $When $last 'app' $Reopened $App
    Assert-That (@($launches | ForEach-Object { $_.pid } | Sort-Object -Unique).Count -eq 3) "$When：不是三個不同的程序"
    Assert-That ($helper.parent -eq $first.pid -and $last.parent -eq $helper.pid) "$When：不是由更新程式自己交接與重開"
    Assert-That (@(Get-Events $first 'ready').Count -eq 1 -and @(Get-Events $first 'committed').Count -eq 1 -and @(Get-Events $first 'stopped').Count -eq 0) "$When：沒有完成提交"
    Assert-That (@(Get-Events $last 'request').Count -eq 0) "$When：重開的程式又收到要求"
    Assert-That (@($Seen.Logs).Count -eq 1) "$When：安裝紀錄不是恰好一份"
    Assert-That ($Seen.ExitedAt -gt 0 -and $Seen.Logs[0].CreatedAt -ge $Seen.ExitedAt) "$When：主程式結束之前就開始安裝"
    Assert-That ($last.time -ge $Seen.Logs[0].CreatedAt) "$When：安裝之前就重開"
    $null = Get-ParameterEvidence $When $Seen $Updates
}

# 安裝前就拒絕：沒有交接程序，沒有安裝紀錄，原因必須是預期的那一個。
function Assert-NoInstallation([string]$When, $Seen, $Fixtures, [string[]]$Requests, [string]$App) {
    Assert-That (@($Seen.Launches).Count -eq 1 -and @($Seen.Logs).Count -eq 0 -and @($Seen.Commands).Count -eq 0) "$When：啟動了交接或安裝程式"
    $only = @($Seen.Launches)[0]
    Assert-Launch $When $only 'app' $Fixtures.old $App
    Assert-That (@(Get-Events $only 'ready').Count -eq 0 -and @(Get-Events $only 'committed').Count -eq 0) "$When：進入了交接"
    $names = @(Get-Events $only 'web' | ForEach-Object { $_.name })
    Assert-That (($names -join '|') -ceq ($Requests -join '|')) "$When：下載的檔案不符（$($names -join '、')）"
}

# 結果只能出現在第一次查詢。
function Assert-Claim([string]$When, $Launch, [string]$Outcome, [string]$Reopened) {
    $answers = @(Get-Events $Launch 'status')
    Assert-That ($answers.Count -eq 2) "$When：沒有查詢兩次結果"
    foreach ($answer in $answers) { Assert-That ($answer.edition -ceq 'Automatic') "$When：沒有辨識為可更新的安裝版（$($answer.edition)）" }
    $result = $answers[0].finished
    Assert-That ($null -ne $result) "$When：沒有取得結果"
    Assert-That ($result.outcome -ceq $Outcome) "$When：結果是 $($result.outcome)，預期 $Outcome"
    Assert-That ($result.from -ceq $OldVersion -and $result.to -ceq $NewVersion -and $result.reopened -ceq $Reopened) "$When：結果的版本不符"
    # 只有執行中的交接程式無法刪除自己；套件必須已刪除。
    Assert-That ($result.leftover -eq 1) "$When：留下 $($result.leftover) 個檔案，預期 1"
    Assert-That ($null -eq $answers[1].finished) "$When：同一個結果領取了兩次"
}

# 每次清理的結果。大小由測試包的實測值核對，不取自清理程式自己的總計。
function Assert-Cleanup([string]$When, $Launch, $Fixtures, [bool]$HasResult) {
    $names = @('fresh', 'boundary', 'in-use')
    if ($Launch.version -ceq $NewVersion) { $names += 'wrong-fingerprint' }
    $names += 'expired', 'again'
    $passes = @(Get-Events $Launch 'pass')
    Assert-That ((@($passes | ForEach-Object { $_.pass }) -join '|') -ceq ($names -join '|')) "$When：清理的次數或順序不符"
    # 每次清理中，套件與副本的預期結果。
    $reasons = @{
        fresh = 'kept:Recent', 'kept:Recent'; boundary = 'kept:Recent', 'kept:Recent'; 'in-use' = 'kept:InUse', 'kept:InUse'
        'wrong-fingerprint' = 'kept:InUse', 'kept:NoEvidence'; expired = 'deleted:', 'deleted:'
    }
    $sizes = @{ package = $Fixtures.new.Size; updater = $Fixtures.old.ExeSize }
    $others = $null
    foreach ($pass in $passes) {
        $label = "$When（$($pass.pass)）"
        Assert-That ($pass.error -ceq '') "$label：清理沒有完成"
        Assert-That ($pass.clock -ceq $(if ($pass.pass -ceq 'fresh') { 'real' } else { 'test' })) "$label：時鐘不符"
        $items = @($pass.items)
        # 鎖可能在這次清理才建立，沒有清理前的大小。其他種類都必須有。
        $created = @($items | Where-Object { $null -eq $_.bytes })
        Assert-That (@($created | Where-Object { $_.kind -cne 'other' }).Count -eq 0) "$label：缺少檔案的大小"
        $total = 0
        foreach ($item in $items) { $total += [long]$item.bytes }
        Assert-That ($pass.before.count -eq $items.Count - $created.Count -and $pass.before.bytes -eq $total) "$label：清理前的總計不符"
        $own = @($items | Where-Object { $_.recorded -eq $true })
        $unknown = @($items | Where-Object { $_.recorded -ne $true })
        $removed = 0
        if ($pass.pass -ceq 'again') { Assert-That ($own.Count -eq 0) "$label：應刪除的檔案還在" }
        else {
            Assert-That ($own.Count -eq 2) "$label：有證據的檔案不是恰好兩個"
            foreach ($index in 0, 1) {
                $kind = @('package', 'updater')[$index]
                $item = @($own | Where-Object { $_.kind -ceq $kind })
                Assert-That ($item.Count -eq 1 -and $item[0].bytes -eq $sizes[$kind]) "$label：$kind 的數量或大小不符"
                $actual = "$($item[0].result):$($item[0].reason)"
                Assert-That ($actual -ceq $reasons[$pass.pass][$index]) "$label：$kind 的結果是 $actual"
                Assert-That ($item[0].remains -eq ($item[0].result -ceq 'kept')) "$label：$kind 的實際狀態與回報不符"
                if ($item[0].result -ceq 'deleted') { $removed += $sizes[$kind] }
            }
        }
        Assert-That ($pass.deleted_bytes -eq $removed) "$label：刪除的位元組不符"
        Assert-That ($pass.after.bytes -eq $total - $removed -and $pass.after.count -eq $items.Count - $(if ($removed) { 2 } else { 0 })) "$label：清理後的總計不符"
        foreach ($item in $unknown) { Assert-That ($item.result -ceq 'kept' -and $item.reason -ceq 'NoEvidence' -and $item.remains -eq $true) "$label：沒有保留無法證明的檔案（$($item.kind)）" }
        $count = { param($kind) @($unknown | Where-Object { $_.kind -ceq $kind }).Count }
        Assert-That ((& $count 'package') -eq 1 -and (& $count 'updater') -eq 1) "$label：來路不明的檔案不完整"
        Assert-That ((& $count 'result') -eq [int]$HasResult) "$label：更新結果的紀錄不符"
        # 鎖與其他檔案每次都相同。
        $list = @($unknown | ForEach-Object { "$($_.kind)=$([long]$_.bytes)" } | Sort-Object) -join '|'
        Assert-That ($null -eq $others -or $list -ceq $others) "$label：其他檔案有變化"
        $others = $list
    }
}

# 動作一返回就先判定，才能做下一件事。逾時或結果不明時，安裝可能還在進行：不更動也不讀取任何檔案。
function Assert-Installed([string]$When, $Result) {
    Assert-That ($null -ne $Result -and $Result.TimedOut -eq $false) "$When：安裝程式逾時"
    Assert-That ($Result.ExitCode -ne 1625) "$When：系統政策禁止安裝（1625）"
    Assert-That ($Result.ExitCode -eq 0) "$When：退出碼是 $($Result.ExitCode)，預期 0"
}
function Assert-Ended([string]$When, $Seen) {
    Assert-That ($null -ne $Seen -and $Seen.TimedOut -eq $false) "$When：程序沒有在期限內全部結束"
}

function Assert-HandoffStep($Step, $Fixtures, [string[]]$Sentinels, [string]$Local) {
    $name = $Step.Name
    $app = Join-Path $Local 'Programs\FolderHelm'
    $updates = Join-Path $Local 'FolderHelm\updates'
    $installed = switch ($name) {
        'uninstall' { $null; break }
        { $_ -cin 'update', 'cleanup-new' } { $Fixtures.new; break }
        default { $Fixtures.old }
    }
    if ($name -cin 'install-old', 'uninstall') { Assert-Installed $name $Step.Result }
    else {
        $seen = $Step.Seen
        Assert-Ended $name $seen
        $only = @($seen.Launches)[0]
        Assert-That ($null -ne $only -and @(Get-Events $only 'request').Count -eq 1) "$name：程式沒有收到要求"
        $stopped = @(Get-Events $only 'stopped')
    }
    switch ($name) {
        { $_ -cin 'bad-signature', 'tampered', 'mismatched' } {
            $requests = $DocumentNames
            if ($name -cne 'bad-signature') { $requests += $PackageName }
            Assert-NoInstallation $name $seen $Fixtures $requests $app
            $reason = @{ 'bad-signature' = '更新清單的簽章不符'; tampered = '更新套件的內容與清單不符'; mismatched = '安裝套件的版本不符' }[$name]
            Assert-That ($stopped.Count -eq 1 -and $stopped[0].reason.Contains($reason) -and $stopped[0].leftover -eq 0) "$name：不是因為「$reason」而停止"
        }
        { $_ -clike 'leave-*' } {
            Assert-NoInstallation $name $seen $Fixtures ($DocumentNames + $PackageName) $app
            Assert-That (@(Get-Events $only 'left').Count -eq 1 -and $stopped.Count -eq 0) "$name：沒有留下套件"
        }
        'failed-update' {
            Assert-Installation $name $seen $Fixtures $Fixtures.old $app $updates
            Assert-That ($Step.ReplacedBeforeFailure -ceq $Fixtures.new.ExeSha256) "$name：無法證明失敗前已換成新版"
            $last = @($seen.Launches)[2]
            Assert-That (@(Get-Events $last 'held').Count -eq 1 -and @(Get-Events $last 'status').Count -eq 0) "$name：重開的程式取走了留給清理的結果"
        }
        'update' {
            Assert-Installation $name $seen $Fixtures $Fixtures.new $app $updates
            Assert-Claim $name @($seen.Launches)[2] 'Installed' $NewVersion
        }
        { $_ -clike 'cleanup-*' } {
            Assert-That (@($seen.Launches).Count -eq 1 -and @($seen.Logs).Count -eq 0) "$name：啟動了其他程式"
            Assert-Launch $name $only 'app' $installed $app
            Assert-That (@($Step.UnknownBefore).Count -eq 2 -and @($Step.UnknownBefore | Where-Object { $_ -cnotmatch '\A[0-9a-f]{64}\z' }).Count -eq 0 -and
                ($Step.UnknownBefore -join '|') -ceq ($Step.UnknownAfter -join '|')) "$name：來路不明的檔案被更動"
            Assert-Cleanup $name $only $Fixtures ($name -ceq 'cleanup-old')
            if ($name -ceq 'cleanup-old') { Assert-Claim $name $only 'Failed { code: 1603 }' $OldVersion }
            else {
                $again = @(Get-Events $only 'status')
                Assert-That ($again.Count -eq 2 -and @($again | Where-Object { $null -ne $_.finished }).Count -eq 0) "$name：已領取的結果又出現"
            }
        }
    }
    Assert-State $name $Step.State $installed $Sentinels
}

# 依序執行驗收。所有動作都由 $Driver 提供，因此可以完全模擬。任何一步不符就停止。
function Invoke-Handoff($Fixtures, [hashtable]$Driver, $Steps) {
    Assert-HandoffFixtures $Fixtures
    Assert-State '起點' (& $Driver.State) $null @('', '')
    & $Driver.Prepare
    $start = & $Driver.State
    $sentinels = @($start.Sentinels)
    Assert-That ($sentinels.Count -eq 2 -and @($sentinels | Where-Object { $_ -cnotmatch '\A[0-9a-f]{64}\z' }).Count -eq 0) '準備：哨兵沒有建立'
    Assert-State '準備' $start $null $sentinels
    $run = {
        param([string]$Action, [string]$Set)
        $seen = & $Driver.Run $Action $Set
        Assert-Ended $name $seen
        $seen
    }
    foreach ($name in $HandoffSteps) {
        $step = [ordered]@{ Name = $name; State = $null }
        switch ($name) {
            # 只安裝舊版。新版一律由程式自己更新。
            'install-old' {
                $step.Result = & $Driver.InstallOld
                Assert-Installed $name $step.Result
            }
            { $_ -cin 'bad-signature', 'tampered', 'mismatched' } { $step.Seen = & $run 'update' $name }
            { $_ -clike 'leave-*' } { $step.Seen = & $run 'leave' 'good' }
            'failed-update' {
                & $Driver.Hold $true
                $step.Seen = & $run 'update' 'fail'
                & $Driver.Hold $false
                $step.ReplacedBeforeFailure = [string](& $Driver.TakeMarker)
            }
            'update' { $step.Seen = & $run 'update' 'good' }
            { $_ -clike 'cleanup-*' } {
                if ($name -ceq 'cleanup-old') { & $Driver.PlaceUnknown }
                $step.UnknownBefore = @(& $Driver.Unknown)
                $step.Seen = & $run 'clean' 'now'
                $step.UnknownAfter = @(& $Driver.Unknown)
            }
            'uninstall' {
                $step.Result = & $Driver.Uninstall $Fixtures.new.ProductCode
                Assert-Installed $name $step.Result
            }
        }
        $step.State = & $Driver.State
        $step = [pscustomobject]$step
        Assert-HandoffStep $step $Fixtures $sentinels (& $Driver.Local)
        $Steps.Add($step)
    }
}

# 管理員端以相同的規則重新判定全部證據，不採信測試帳號自己的結論。
function Assert-HandoffReport($Report, $Fixtures, [string]$ExpectedLocalAppData) {
    Assert-That ($Report.Error -ceq '') "驗收失敗：$($Report.Error)"
    Assert-That ($Report.IsSettled -eq $true) '驗收失敗：還有程序沒有結束'
    Assert-That ($ExpectedLocalAppData -and $Report.LocalAppData -eq $ExpectedLocalAppData) '驗收失敗：不是在測試帳號的設定檔執行'
    $names = @($Report.Steps | ForEach-Object { $_.Name })
    Assert-That (($names -join '|') -ceq ($HandoffSteps -join '|')) "驗收失敗：步驟不完整（$($names -join '、')）"
    $sentinels = @($Report.Steps[0].State.Sentinels)
    Assert-That ($sentinels.Count -eq 2 -and @($sentinels | Where-Object { $_ -cnotmatch '\A[0-9a-f]{64}\z' }).Count -eq 0) '驗收失敗：沒有哨兵'
    foreach ($step in $Report.Steps) {
        try { Assert-HandoffStep $step $Fixtures $sentinels $ExpectedLocalAppData } catch { throw "驗收失敗：$($_.Exception.Message)" }
    }
}

# 只列出判讀需要的欄位，不含帳號、路徑與檔名。中途失敗時列出已完成的步驟。
function Get-HandoffSummary($Report, $Fixtures) {
    "- 測試包：同一份原始碼加上探針的 $OldVersion 與 $NewVersion，使用臨時金鑰，不是正式發行檔"
    '- 畫面由探針取代：以下不包含按下「立即更新」或在安裝視窗取消'
    ''
    '| 步驟 | 程序 | 安裝次數 | 之後的版本 | 執行檔 SHA-256 | 結果 |'
    '|---|---|---|---|---|---|'
    foreach ($step in $Report.Steps) {
        $seen = if ($step.PSObject.Properties['Seen']) { $step.Seen }
        $programs = if ($seen) { @($seen.Launches | ForEach-Object { "$($_.role) $($_.version)" }) -join ' → ' } else { '腳本' }
        $count = if ($seen) { @($seen.Logs).Count } else { "退出碼 $($step.Result.ExitCode)" }
        $outcome = if ($seen) {
            @($seen.Launches | ForEach-Object { $_.events } | ForEach-Object {
                    if ($_.event -ceq 'stopped') { $_.reason } elseif ($_.event -ceq 'status' -and $_.finished) { $_.finished.outcome }
                }) -join '；'
        }
        $version = @($step.State.Products | ForEach-Object { $_.Version }) -join '、'
        "| $($step.Name) | $programs | $count | $version | $($step.State.ExeSha256) | $outcome |"
    }
    foreach ($step in $Report.Steps) {
        if ($step.Name -cin 'failed-update', 'update') {
            $proof = Get-ParameterEvidence $step.Name $step.Seen (Join-Path $Report.LocalAppData 'FolderHelm\updates')
            "- $($step.Name) 的安裝參數：命令列$($proof.Arguments)；重新啟動管理員$($proof.RestartManager)；不重新開機$($proof.NoRestart)"
        }
        if ($step.Name -clike 'cleanup-*') {
            ''
            "| $($step.Name) | 時鐘 | 清理前 | 刪除 | 清理後 | 保留理由 |"
            '|---|---|---|---|---|---|'
            foreach ($pass in Get-Events @($step.Seen.Launches)[0] 'pass') {
                $kept = @($pass.items | Where-Object { $_.result -cne 'deleted' } | Group-Object kind, reason | ForEach-Object { "$($_.Name)×$($_.Count)" }) -join '；'
                $deleted = @($pass.items | Where-Object { $_.result -ceq 'deleted' }).Count
                "| $($pass.pass) | $($pass.clock) | $($pass.before.count) 個 $($pass.before.bytes) | $deleted 個 $($pass.deleted_bytes) | $($pass.after.count) 個 $($pass.after.bytes) | $kept |"
            }
            ''
        }
    }
    '- 清理只有 fresh 使用真實時間，其餘使用測試時鐘；**真正隔天的清理仍待驗**'
}

# ── 使用者端：真實動作。使用 user.ps1 的函式與位置 ─────────────

# 等待所有程序結束的上限，以及結束後再觀察多久，確認沒有第二次重開。
$HandoffTimeout = 10 * 60 * 1000
$QuietTime = 15 * 1000

function Test-Running { @(Get-Process | Where-Object { $_.ProcessName -match '\Afolderhelm(-updater-[0-9a-f]{32})?\z' }).Count -gt 0 }
function Get-Milliseconds([DateTime]$Time) { [long]($Time.ToUniversalTime() - [DateTime]'1970-01-01').TotalMilliseconds }
function Get-EventFiles { @([IO.Directory]::GetFiles((Join-Path $probe 'events'), '*.jsonl')) }
function Get-InstallerLogs { @([IO.Directory]::GetFiles([IO.Path]::GetTempPath(), 'MSI*.LOG')) }

# 每個程序一份紀錄，依啟動時間排列。正在寫入而讀不完整時會拋出錯誤，由呼叫端重試。
function Read-Launches([string[]]$Known) {
    $found = foreach ($file in Get-EventFiles) {
        if ($Known -ccontains $file) { continue }
        $stream = [IO.File]::Open($file, 'Open', 'Read', 'ReadWrite, Delete')
        try { $text = (New-Object IO.StreamReader $stream, ([Text.Encoding]::UTF8)).ReadToEnd() } finally { $stream.Dispose() }
        $entries = @($text -split '\n' | Where-Object { $_ } | ForEach-Object { $_ | ConvertFrom-Json })
        Assert-That ($entries.Count -gt 0 -and $entries[0].event -ceq 'start') '程序的紀錄不完整'
        $launch = $entries[0]
        $launch | Add-Member events @($entries | Select-Object -Skip 1)
        $launch
    }
    @($found | Sort-Object { $_.time }, { $_.pid })
}

# 從整份紀錄挑出與參數有關的每一行，去掉行首的程序與時間後合併相同的行，並移除帳號與路徑。
# 命令列只留下這兩個參數。數量或長度超過上限時計入 Omitted，判定時拒收，不會悄悄略過。
function Select-InstallerLines([string]$Log, [string]$ProfilePath, [string]$UserName) {
    $found = New-Object Collections.Generic.List[string]
    $omitted = 0
    foreach ($line in $Log -split '\r?\n') {
        if ($line -notmatch 'RESTART MANAGER:|(?<!\w)(REBOOT|MSIRESTARTMANAGERCONTROL)(?!\w)') { continue }
        $line = $line -replace '\AMSI \([a-z]\) \([^)]*\)( \[[^\]]*\])?: ', ''
        if ($line -match '\ACommand Line: ') {
            # 參數名稱不分大小寫，在這裡統一成大寫。
            $line = 'Command Line:' + (@([regex]::Matches($line, '(?i)(?<=\s)(REBOOT|MSIRESTARTMANAGERCONTROL)=("[^"]*"|\S*)') | ForEach-Object { " $($_.Groups[1].Value.ToUpperInvariant())=$($_.Groups[2].Value)" }) -join '')
        }
        $line = $line -replace [regex]::Escape($ProfilePath), '%USERPROFILE%' -replace [regex]::Escape($UserName), '<測試帳號>' -replace 'S-1-5-21[-\d]+', '<SID>'
        if ($found.Contains($line)) { continue }
        if ($line.Length -gt 200 -or $found.Count -ge 40) { $omitted++ } else { $found.Add($line) }
    }
    [pscustomobject]@{
        Lines = $found.ToArray()
        Omitted = $omitted
        # 有開頭與結尾，而且沒有漏寫，才能說「沒有相反的證據」。
        IsComplete = $Log.Contains('=== Verbose logging started:') -and $Log.Contains('=== Verbose logging stopped:') -and -not $Log.Contains('Some log might be lost')
    }
}

# 記下交接程序啟動的每一個程式。同一個程序只記一次；剛啟動時讀不到的欄位，下次再補。
function Add-Commands($Seen, [int]$HelperId) {
    # 查不到只代表沒有證據，不清除已取得的部分。
    try { $processes = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $HelperId") } catch { return }
    foreach ($process in $processes) {
        # 重開的安裝版另外核對，不算在內。
        if ($process.Name -eq 'folderhelm.exe' -and (-not $process.ExecutablePath -or $process.ExecutablePath -eq $executable)) { continue }
        $key = "$($process.ProcessId) $(if ($process.CreationDate) { ([DateTime]$process.CreationDate).Ticks })"
        $path, $line = [string]$process.ExecutablePath, [string]$process.CommandLine
        $same = @($Seen.Commands | Where-Object { $_.Key -ceq $key -and (-not $_.Path -or -not $path -or $_.Path -ceq $path) -and (-not $_.Line -or -not $line -or $_.Line -ceq $line) })
        if ($same.Count) {
            if ($path) { $same[0].Path = $path }
            if ($line) { $same[0].Line = $line }
        }
        else { $Seen.Commands += [pscustomobject]@{ Key = $key; Parent = $HelperId; Name = [string]$process.Name; Path = $path; Line = $line } }
    }
}

# 啟動安裝版一次，等它與後續所有程序結束。只觀察，不代為安裝或重開，也不強制結束任何程序。
function Invoke-Probe([string]$Action, [string]$Set) {
    $known = Get-EventFiles
    $oldLogs = Get-InstallerLogs
    New-File (Join-Path $probe 'request.txt') "$Action $Set"
    # 更新會由程式自己安裝新版，失敗後的善後因此也要包含它。
    if ($Action -ceq 'update') { $script:attempted += $plan.Fixtures.new.ProductCode }
    # 直到確認全部結束之前，都視為可能還在安裝。
    $script:settled = $false
    $seen = [pscustomobject]@{ TimedOut = $true; ExitedAt = 0; Launches = @(); Logs = @(); Commands = @() }
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $executable
    $start.UseShellExecute = $false
    $process = [Diagnostics.Process]::Start($start)
    $quietSince = -1
    while ($watch.ElapsedMilliseconds -lt $HandoffTimeout) {
        $ended = $false
        if ($process.HasExited) {
            # 紀錄可能正在寫入，讀不完整就下次再讀。
            try {
                $seen.Launches = @(Read-Launches $known)
                $ended = $seen.Launches.Count -gt 0 -and @($seen.Launches | Where-Object { @(Get-Events $_ 'exit').Count -eq 0 }).Count -eq 0
            }
            catch { $ended = $false }
            $helper = @($seen.Launches | Where-Object { $_.role -ceq 'helper' })
            if ($helper.Count -eq 1 -and -not $ended) { Add-Commands $seen $helper[0].pid }
        }
        if (-not $ended -or (Test-Running)) { $quietSince = -1 }
        elseif ($quietSince -lt 0) { $quietSince = $watch.ElapsedMilliseconds }
        elseif ($watch.ElapsedMilliseconds - $quietSince -ge $QuietTime) {
            $seen.TimedOut = $false
            $script:settled = $true
            break
        }
        Start-Sleep -Milliseconds 200
    }
    if ($process.HasExited) { $seen.ExitedAt = Get-Milliseconds $process.ExitTime }
    $script:trace = @(foreach ($launch in $seen.Launches) {
            "$($launch.role) $($launch.version)：" + (@($launch.events | ForEach-Object {
                        if ($_.event -cin 'stopped', 'error', 'web', 'exit', 'pass') { "$($_.event)=" + (@($_.PSObject.Properties | Where-Object { $_.Name -cin 'reason', 'text', 'name', 'code', 'pass' } | ForEach-Object { $_.Value }) -join ' ') } else { $_.event }
                    }) -join '、')
        })
    # 安裝可能還在進行，不再碰任何檔案。
    if ($seen.TimedOut) { return $seen }
    $profileFolder = [Environment]::GetFolderPath('UserProfile')
    $seen.Logs = @(foreach ($file in Get-InstallerLogs) {
            if ($oldLogs -ccontains $file) { continue }
            $script:lastLog = [IO.File]::ReadAllText($file)
            $log = Select-InstallerLines $script:lastLog $profileFolder ([Environment]::UserName)
            $log | Add-Member CreatedAt (Get-Milliseconds ([IO.File]::GetCreationTimeUtc($file)))
            $log
        })
    $seen
}

# 由管理員提供的唯讀測資複製一份，逐檔核對。
function Copy-Origin {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'origin') -Destination $probe -Recurse
    foreach ($set in $plan.Fixtures.Origin.PSObject.Properties) {
        foreach ($file in $set.Value.Files.PSObject.Properties) {
            Assert-That ((Get-Hash (Join-Path $probe "origin\$($set.Name)\$($file.Name)")) -ceq $file.Value) "測試包 $($set.Name) 的內容不符"
        }
    }
}

function New-HandoffDriver {
    $script:probe = Join-Path $local 'fha-probe'
    $updates = Join-Path $data 'updates'
    # 名稱與正式檔案相同，但沒有紀錄可以證明來源。
    $script:unknownFiles = @("FolderHelm-updater-$([guid]::NewGuid().ToString('N')).exe", "FolderHelm-$NewVersion-x64-$([guid]::NewGuid().ToString('N')).msi" | ForEach-Object { Join-Path $updates $_ })
    @{
        Local = { $local }
        State = { Get-State }
        Prepare = {
            # 已存在就失敗，不沿用也不覆寫。
            $null = New-Item -ItemType Directory -Path $logs
            $null = New-Item -ItemType Directory -Path $data
            $null = New-Item -ItemType Directory -Path $probe
            $null = New-Item -ItemType Directory -Path (Join-Path $probe 'events')
            foreach ($file in $sentinelFiles) { New-File $file "驗收哨兵 $([guid]::NewGuid())" }
            Copy-Origin
        }
        InstallOld = { Install-Fixture 'old' '' }
        Uninstall = { param($Code) Uninstall-Product $Code }
        Run = { param($Action, $Set) Invoke-Probe $Action $Set }
        Hold = { param($On) if ($On) { New-File (Join-Path $probe 'hold.txt') '' } else { [IO.File]::Delete((Join-Path $probe 'hold.txt')) } }
        TakeMarker = {
            $hash = Get-Hash $marker
            # 內容不符就留在原處，後續核對會失敗。
            if ($hash -ceq $plan.Fixtures.new.ExeSha256) { [IO.File]::Delete($marker) }
            $hash
        }
        PlaceUnknown = { foreach ($file in $script:unknownFiles) { New-File $file "來路不明 $([guid]::NewGuid())" } }
        Unknown = { foreach ($file in $script:unknownFiles) { Get-Hash $file } }
    }
}
