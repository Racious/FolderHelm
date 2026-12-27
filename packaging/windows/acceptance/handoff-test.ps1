<#
.SYNOPSIS
離線測試更新交接與清理的驗收規則。不執行安裝程式、不建立帳號，也不啟動 FolderHelm。
.DESCRIPTION
程序、安裝紀錄與清理結果都是模擬；替換、測試包與簽署則產生真實檔案，都在 target\tmp 下自建的
資料夾，結束時移除。需要 Node.js 22。
#>
[CmdletBinding()]
param()
. (Join-Path $PSScriptRoot 'checks.ps1')
. (Join-Path $PSScriptRoot 'handoff.ps1')
$packaging = Split-Path -Parent $PSScriptRoot
$repository = (Resolve-Path (Join-Path $packaging '..\..')).ProviderPath
Import-Module (Join-Path $packaging 'FolderHelm.Msi.psm1')

$script:passed = 0
# 沿用第一階段測試的工具：只載入函式，不執行其中的測試。
$tree = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'test.ps1'), [ref]$null, [ref]$null)
$functions = @($tree.EndBlock.Statements | Where-Object { $_ -is [Management.Automation.Language.FunctionDefinitionAst] } | ForEach-Object { $_.Extent.Text }) -join "`n"
. ([scriptblock]::Create($functions.Replace('(Join-Path $PSScriptRoot ', '(Join-Path $scripts ')))
$scripts = $PSScriptRoot
$userSid = 'S-1-5-21-1-2-3-1001'
$profilePath = 'C:\Users\fha-0123abcd'
$localPath = "$profilePath\AppData\Local"
$appFolder = "$localPath\Programs\FolderHelm"
$updateFolder = "$localPath\FolderHelm\updates"

# ── 模型：獨立寫出每一步應有的證據 ──────────────────────

function New-HandoffFixtures {
    $origin = [ordered]@{}
    $number = 0
    foreach ($set in 'good', 'fail', 'bad-signature', 'tampered', 'mismatched', 'slow', 'restart') {
        $origin[$set] = @{ Size = 700; Files = [ordered]@{ 'FolderHelm-update.json' = "$number" * 64; 'FolderHelm-update.json.sig' = "$number" * 64; 'FolderHelm-0.1.1-x64.msi' = "$number" * 64 } }
        $number++
    }
    $item = {
        param($Version, $Code, $Hash, $Exe)
        @{ Name = 'FolderHelm'; Version = $Version; ProductCode = "{$($Code * 36)}"; UpgradeCode = '{3C13EFFA-8184-4503-BB56-F4DB6BA31CFA}'; Comment = '同源測試版，不是正式發行檔'
            InjectsFailure = $false; Size = 700; Sha256 = $Hash * 64; ExeSize = 3000; ExeSha256 = $Exe * 64 }
    }
    $fixtures = @{
        old = & $item '0.1.0' 'A' '9' 'a'; new = & $item '0.1.1' 'B' '0' 'b'; fail = & $item '0.1.1' 'B' '1' 'b'; mismatched = & $item '0.1.0' 'A' '4' 'a'
        Origin = $origin; PublicKey = 'c' * 64; ProductionKey = 'd' * 64
    }
    $fixtures.fail.InjectsFailure = $true
    ConvertTo-Json $fixtures -Depth 8 | ConvertFrom-Json
}
function New-Launch([string]$Role, [int]$Id, [int]$Parent, [long]$Time, [string]$Version, [object[]]$Events) {
    $exe = if ($Role -ceq 'helper') { "$updateFolder\FolderHelm-updater-$('e' * 32).exe" } else { "$appFolder\folderhelm.exe" }
    @{ event = 'start'; role = $Role; pid = $Id; parent = $Parent; time = $Time; version = $Version; exe = $exe
        sha256 = $(if ($Version -ceq '0.1.0') { 'a' } else { 'b' }) * 64; events = @($Events) + @{ event = 'exit'; code = 0 } }
}
function New-Web([string[]]$Names) { foreach ($name in $Names) { @{ event = 'web'; name = $name } } }
function New-Status($Finished) { @{ event = 'status'; edition = 'Automatic'; finished = $Finished } }
function New-Finished([string]$Outcome, [string]$Reopened) { @{ from = '0.1.0'; to = '0.1.1'; outcome = $Outcome; reopened = $Reopened; leftover = 1 } }
function New-Pass([string]$Name, [string]$Package, [string]$Updater, [bool]$HasResult) {
    $items = @(
        @{ kind = 'other'; recorded = $false; bytes = 0; result = 'kept'; reason = 'NoEvidence'; remains = $true }
        @{ kind = 'package'; recorded = $false; bytes = 50; result = 'kept'; reason = 'NoEvidence'; remains = $true }
        @{ kind = 'updater'; recorded = $false; bytes = 50; result = 'kept'; reason = 'NoEvidence'; remains = $true })
    if ($HasResult) { $items += @{ kind = 'result'; recorded = $false; bytes = 200; result = 'kept'; reason = 'NoEvidence'; remains = $true } }
    $removed = 0
    foreach ($own in @('package', $Package, 700), @('updater', $Updater, 3000)) {
        if (-not $own[1]) { continue }
        $gone = $own[1] -ceq 'deleted'
        if ($gone) { $removed += $own[2] }
        $items += @{ kind = $own[0]; recorded = $true; bytes = $own[2]; result = $(if ($gone) { 'deleted' } else { 'kept' }); reason = $(if ($gone) { '' } else { $own[1] }); remains = -not $gone }
    }
    # 第一次清理才建立鎖。
    $created = 0
    if ($Name -ceq 'fresh' -and $HasResult) { $items[0].bytes = $null; $created = 1 }
    $total = 100 + $(if ($HasResult) { 200 } else { 0 }) + $(if ($Package) { 3700 } else { 0 })
    @{ event = 'pass'; pass = $Name; clock = $(if ($Name -ceq 'fresh') { 'real' } else { 'test' }); error = ''; deleted_bytes = $removed
        before = @{ count = $items.Count - $created; bytes = $total }; after = @{ count = $items.Count - $(if ($removed) { 2 } else { 0 }); bytes = $total - $removed }; items = $items }
}
function New-Seen([object[]]$Launches, [bool]$Installs) {
    $installer = Join-Path ([Environment]::SystemDirectory) ('msi' + 'exec.exe')
    $command = @{ Key = '25 1'; Parent = 20; Name = (Split-Path -Leaf $installer); Path = $installer
        Line = "`"$installer`" /i `"$updateFolder\FolderHelm-0.1.1-x64-$('f' * 32).msi`" /passive /norestart MSIRESTARTMANAGERCONTROL=Disable" }
    $lines = 'Command Line: REBOOT=ReallySuppress MSIRESTARTMANAGERCONTROL=Disable', "PROPERTY CHANGE: Adding REBOOT property. Its value is 'ReallySuppress'.", $disabledLine,
    'Property(C): MSIRESTARTMANAGERCONTROL = Disable', 'Property(S): REBOOT = ReallySuppress'
    @{ TimedOut = $false; ExitedAt = 1500; Launches = $Launches
        Commands = @(if ($Installs) { $command })
        Logs = @(if ($Installs) { @{ CreatedAt = 1600; IsComplete = $true; Omitted = 0; Lines = $lines } }) }
}
$disabledLine = 'RESTART MANAGER: Disabled by MSIRESTARTMANAGERCONTROL property; Windows Installer will use the built-in FilesInUse functionality.'

# 依步驟產生正確的觀測。$Fault 收到「步驟名稱、觀測或安裝結果、模型」，可以直接修改。
# $Replace 以其他動作取代同名的模擬動作。model.Trace 記下每一次動作，包括只讀取的。
function Invoke-HandoffSimulation([scriptblock]$Fault = {}, $Steps = (New-Object Collections.Generic.List[object]), $Fixtures = (New-HandoffFixtures), [hashtable]$Replace = @{}) {
    $model = @{ Installed = $null; Marker = ''; Sentinels = @('', ''); Extra = @{}; Step = 0; Hold = $false; Unknown = @(); Calls = New-Object Collections.Generic.List[string]; Trace = New-Object Collections.Generic.List[string]; Fixtures = $Fixtures }
    $names = 'install-old', 'bad-signature', 'tampered', 'mismatched', 'leave-before-failure', 'failed-update', 'cleanup-old', 'leave-before-update', 'update', 'cleanup-new', 'uninstall'
    $documents = 'FolderHelm-update.json', 'FolderHelm-update.json.sig'
    $all = $documents + 'FolderHelm-0.1.1-x64.msi'
    $finish = {
        param($Value)
        $value = ConvertTo-Json $Value -Depth 12 | ConvertFrom-Json
        $null = & $Fault $names[$model.Step] $value $model
        $model.Step++
        $value
    }
    $request = @{ event = 'request'; text = 'x' }
    $commit = @(@{ event = 'ready' }, @{ event = 'committed' })
    $actions = @{
        Local = { $localPath }
        Prepare = { $model.Calls.Add('prepare'); $model.Sentinels = @(('c' * 64), ('d' * 64)) }
        State = {
            $item = $model.Installed
            $state = @{ Products = @(); Entries = @(); MachineEntries = 0; HasFolder = $false; Files = @(); ExpectedExe = "$appFolder\folderhelm.exe"; ExeSha256 = ''
                HasShortcut = $false; ShortcutTarget = ''; HasInstallerKey = $false; HasMarker = [bool]$model.Marker; Sentinels = $model.Sentinels }
            if ($item) {
                $state.Products = @([pscustomobject]@{ Code = $item.ProductCode; Version = $item.Version; IsPerUser = $true; ExePath = $state.ExpectedExe })
                $state.Entries = @([pscustomobject]@{ Code = $item.ProductCode; Version = $item.Version })
                $state.HasFolder = $true; $state.Files = @('folderhelm.exe'); $state.ExeSha256 = $item.ExeSha256
                $state.HasShortcut = $true; $state.ShortcutTarget = $state.ExpectedExe; $state.HasInstallerKey = $true
            }
            foreach ($key in $model.Extra.Keys) { $state[$key] = $model.Extra[$key] }
            [pscustomobject]$state
        }
        InstallOld = { $model.Calls.Add('install-old'); $model.Installed = $Fixtures.old; & $finish @{ TimedOut = $false; ExitCode = 0; Seconds = 1; Log = '' } }
        Uninstall = {
            param($Code)
            $model.Calls.Add("uninstall $Code")
            $model.Installed = $null
            & $finish @{ TimedOut = $false; ExitCode = 0; Seconds = 1; Log = '' }
        }
        Hold = { param($On) $model.Hold = $On }
        TakeMarker = { $model.Marker; $model.Marker = '' }
        PlaceUnknown = { $model.Calls.Add('unknown'); $model.Unknown = @(('1' * 64), ('2' * 64)) }
        Unknown = { $model.Unknown }
        Run = {
            param($Action, $Set)
            $model.Calls.Add("$Action $Set")
            $version = $model.Installed.Version
            $app = { param($Events) New-Launch 'app' 10 1 1000 $version (@($request) + $Events) }
            $stop = { param($Names, $Reason) New-Seen @(& $app (@(New-Web $Names) + @{ event = 'stopped'; reason = $Reason; leftover = 0 })) $false }
            $seen = switch ("$Action $Set") {
                'update bad-signature' { & $stop $documents '更新清單的簽章不符，內容可能遭到更動。' }
                'update tampered' { & $stop $all '更新套件的內容與清單不符。' }
                'update mismatched' { & $stop $all '安裝套件的版本不符，已停止更新。' }
                'leave good' { New-Seen @(& $app (@(New-Web $all) + @{ event = 'left' })) $false }
                'update fail' {
                    $model.Marker = 'b' * 64
                    $after = if ($model.Hold) { @{ event = 'held' } } else { New-Status $null }
                    New-Seen @((& $app (@(New-Web $all) + $commit)), (New-Launch 'helper' 20 10 1200 '0.1.0' @()), (New-Launch 'app' 30 20 2000 '0.1.0' @($after))) $true
                }
                'update good' {
                    $model.Installed = $Fixtures.new
                    New-Seen @((& $app (@(New-Web $all) + $commit)), (New-Launch 'helper' 20 10 1200 '0.1.0' @()), (New-Launch 'app' 30 20 2000 '0.1.1' @((New-Status (New-Finished 'Installed' '0.1.1')), (New-Status $null)))) $true
                }
                'clean now' {
                    $old = $version -ceq '0.1.0'
                    $events = @((New-Pass 'fresh' 'Recent' 'Recent' $old), (New-Pass 'boundary' 'Recent' 'Recent' $old), (New-Pass 'in-use' 'InUse' 'InUse' $old))
                    if (-not $old) { $events += New-Pass 'wrong-fingerprint' 'InUse' 'NoEvidence' $old }
                    $events += (New-Pass 'expired' 'deleted' 'deleted' $old), (New-Pass 'again' '' '' $old)
                    $events += (New-Status $(if ($old) { New-Finished 'Failed { code: 1603 }' '0.1.0' })), (New-Status $null)
                    New-Seen @(& $app $events) $false
                }
                default { throw "沒有預期的要求：$Action $Set" }
            }
            & $finish $seen
        }
    }
    foreach ($key in $Replace.Keys) { $actions[$key] = $Replace[$key] }
    $driver = @{}
    foreach ($key in $actions.Keys) {
        $driver[$key] = {
            $model.Trace.Add($key)
            & $actions[$key] @args
        }.GetNewClosure()
    }
    Invoke-Handoff $Fixtures $driver $Steps
    $model
}
function New-HandoffReport([scriptblock]$Change = {}) {
    $list = New-Object Collections.Generic.List[object]
    $null = Invoke-HandoffSimulation -Steps $list
    $report = [pscustomobject]@{ Error = ''; IsSettled = $true; LocalAppData = $localPath; Steps = $list.ToArray(); Cleaned = ''; LogEvidence = @() }
    # 與正式流程相同的深度，經過一次 JSON 轉換。
    $report = ConvertTo-Json $report -Depth 12 -Compress | ConvertFrom-Json
    $null = & $Change $report
    $report
}

# ── 規則 ─────────────────────────────────────

Test-Case '完整流程：三種拒絕、失敗回復、更新、兩次清理與解除' {
    $list = New-Object Collections.Generic.List[object]
    $result = Invoke-HandoffSimulation -Steps $list
    $expected = "prepare|install-old|update bad-signature|update tampered|update mismatched|leave good|update fail|unknown|clean now|leave good|update good|clean now|uninstall {$('B' * 36)}"
    Assert-That (($result.Calls -join '|') -ceq $expected) "動作不符：$($result.Calls -join '|')"
    Assert-That ((@($list | ForEach-Object { $_.Name }) -join '|') -ceq 'install-old|bad-signature|tampered|mismatched|leave-before-failure|failed-update|cleanup-old|leave-before-update|update|cleanup-new|uninstall') '步驟不符'
}
Test-Case '任何一步的證據不足、重複或矛盾都不通過，而且立即停止' {
    $again = { param($seen) $seen.Launches += (ConvertTo-Json $seen.Launches[2] -Depth 9 | ConvertFrom-Json); $seen.Launches[3].pid = 40 }
    $event = { param($launch, $name) @($launch.events | Where-Object { $_.event -ceq $name }) }
    $drop = { param($launch, $name) $launch.events = @($launch.events | Where-Object { $_.event -cne $name }) }
    $pass = { param($seen, $name) @($seen.Launches[0].events | Where-Object { $_.event -ceq 'pass' -and $_.pass -ceq $name })[0] }
    $own = { param($seen, $name, $kind) @((& $pass $seen $name).items | Where-Object { $_.recorded -and $_.kind -ceq $kind })[0] }
    # 步驟、預期原因、異常。$s 是觀測或安裝結果，$m 是模型。
    $cases = @(
        @('install-old', '1625', { $s.ExitCode = 1625 }), @('install-old', '逾時', { $s.TimedOut = $true }), @('install-old', '不是預期的產品', { $m.Installed = $m.Fixtures.new }),
        # 交接前拒絕：不得有交接程序、安裝紀錄或安裝結果。
        @('bad-signature', '啟動了交接', { $s.Logs = @([pscustomobject]@{ CreatedAt = 1; Lines = @() }) }), @('bad-signature', '啟動了交接', { $s.Launches = @($s.Launches[0], $s.Launches[0]) }), @('bad-signature', '啟動了交接', { $s.Commands = @('x') }),
        @('bad-signature', '進入了交接', { $s.Launches[0].events += [pscustomobject]@{ event = 'ready' } }), @('bad-signature', '下載的檔案不符', { $s.Launches[0].events += [pscustomobject]@{ event = 'web'; name = 'FolderHelm-0.1.1-x64.msi' } }),
        @('bad-signature', '不是因為', { (& $event $s.Launches[0] 'stopped')[0].reason = 'GitHub 太久沒有回應，請稍後重試。' }), @('bad-signature', '不是預期的產品', { $m.Installed = $m.Fixtures.new }), @('bad-signature', '逾時|期限', { $s.TimedOut = $true }), @('bad-signature', '期限', { $s.TimedOut = $null }),
        @('tampered', '不是因為', { (& $event $s.Launches[0] 'stopped')[0].reason = '更新清單的簽章不符' }), @('tampered', '下載的檔案不符', { & $drop $s.Launches[0] 'web' }), @('mismatched', '不是因為', { & $drop $s.Launches[0] 'stopped' }), @('mismatched', '不是因為', { (& $event $s.Launches[0] 'stopped')[0].leftover = 1 }),
        @('leave-before-failure', '沒有留下套件', { & $drop $s.Launches[0] 'left' }), @('leave-before-failure', '沒有收到要求', { $s.Launches = @() }),
        # 失敗後恰好重開一次原版。
        @('failed-update', '重開次數是 0', { $s.Launches = @($s.Launches[0..1]) }), @('failed-update', '重開次數是 2', { & $again $s }), @('failed-update', '不是預期的版本', { $s.Launches[2].version = '0.1.1'; $s.Launches[2].sha256 = 'b' * 64 }),
        @('failed-update', '無法證明', { $m.Marker = '' }), @('failed-update', '無法證明', { $m.Marker = 'a' * 64 }), @('failed-update', '不是預期的產品', { $m.Installed = $m.Fixtures.new }), @('failed-update', '安裝紀錄不是恰好一筆', { $m.Installed = $null }),
        @('failed-update', '雜湊不符', { $m.Extra.ExeSha256 = 'b' * 64 }), @('failed-update', '取走了', { $s.Launches[2].events += [pscustomobject]@{ event = 'status' } }), @('failed-update', '安裝紀錄不是恰好一份', { $s.Logs = @() }),
        # 清理：剛完成、剛好 24 小時、使用中、指紋不符都保留，超過才刪除。
        @('cleanup-old', 'fresh.*package 的結果', { (& $own $s 'fresh' 'package').result = 'deleted' }), @('cleanup-old', 'boundary.*updater 的結果', { (& $own $s 'boundary' 'updater').result = 'deleted' }),
        @('cleanup-old', 'boundary.*package 的結果', { (& $own $s 'boundary' 'package').reason = 'InUse' }), @('cleanup-old', 'in-use.*updater 的結果', { (& $own $s 'in-use' 'updater').reason = 'Recent' }),
        @('cleanup-old', 'expired.*package 的結果', { $item = & $own $s 'expired' 'package'; $item.result = 'kept'; $item.reason = 'Recent' }), @('cleanup-old', '實際狀態', { (& $own $s 'expired' 'package').remains = $true }),
        @('cleanup-old', '刪除的位元組', { (& $pass $s 'expired').deleted_bytes = 1 }), @('cleanup-old', '清理前的總計', { (& $pass $s 'fresh').before.bytes = 1 }), @('cleanup-old', '清理後的總計', { (& $pass $s 'expired').after.count = 9 }), @('cleanup-old', '清理後的總計', { (& $pass $s 'expired').after.bytes = 1 }),
        @('cleanup-old', '缺少檔案的大小', { (& $own $s 'fresh' 'package').bytes = $null }), @('cleanup-old', '數量或大小', { $item = & $own $s 'fresh' 'updater'; $item.bytes = 2999; (& $pass $s 'fresh').before.bytes = 3999 }), @('cleanup-old', '應刪除的檔案還在', { (& $pass $s 'again').items[0].recorded = $true }),
        @('cleanup-old', '次數或順序', { $s.Launches[0].events = @($s.Launches[0].events | Where-Object { $_.event -cne 'pass' -or $_.pass -cne 'boundary' }) }), @('cleanup-old', '時鐘', { (& $pass $s 'fresh').clock = 'test' }), @('cleanup-old', '沒有完成', { (& $pass $s 'fresh').error = 'Busy' }),
        @('cleanup-old', '無法證明的檔案（result）', { @((& $pass $s 'expired').items | Where-Object { $_.kind -ceq 'result' })[0].remains = $false }), @('cleanup-old', '更新結果的紀錄', { $list = & $pass $s 'fresh'; $list.items = @($list.items | Where-Object { $_.kind -cne 'result' }); $list.before.count--; $list.before.bytes -= 200; $list.after.count--; $list.after.bytes -= 200 }),
        @('cleanup-old', '來路不明的檔案被更動', { $m.Unknown = @(('1' * 64), ('3' * 64)) }), @('cleanup-old', '來路不明的檔案被更動', { $m.Unknown = @(('1' * 64), '') }), @('cleanup-old', '使用者檔案', { $m.Sentinels = @('', ('d' * 64)) }),
        @('cleanup-old', '預期 Failed', { (& $event $s.Launches[0] 'status')[0].finished.outcome = 'Failed { code: 1618 }' }), @('cleanup-old', '領取了兩次', { $list = & $event $s.Launches[0] 'status'; $list[1].finished = $list[0].finished }), @('cleanup-old', '沒有取得結果', { (& $event $s.Launches[0] 'status')[0].finished = $null }),
        # 成功後恰好由交接程式重開一次新版。
        @('update', '重開次數是 0', { $s.Launches = @($s.Launches[0..1]) }), @('update', '重開次數是 2', { & $again $s }), @('update', '不是預期的版本', { $s.Launches[2].version = '0.1.0'; $s.Launches[2].sha256 = 'a' * 64 }), @('update', '不是預期的版本', { $s.Launches[2].sha256 = 'e' * 64 }),
        @('update', '預期的位置', { $s.Launches[2].exe = 'C:\other\folderhelm.exe' }), @('update', '預期的位置', { $s.Launches[1].exe = "$appFolder\folderhelm.exe" }), @('update', '三個不同的程序', { $s.Launches[2].pid = 10 }), @('update', '自己交接與重開', { $s.Launches[2].parent = 1 }), @('update', '自己交接與重開', { $s.Launches[1].parent = 1 }),
        @('update', '交接程序不是', { $s.Launches = @($s.Launches[0], $s.Launches[2]) }), @('update', '沒有完成提交', { & $drop $s.Launches[0] 'committed' }), @('update', '又收到要求', { $s.Launches[2].events += [pscustomobject]@{ event = 'request' } }), @('update', '正常結束', { & $drop $s.Launches[1] 'exit' }), @('update', '正常結束', { (& $event $s.Launches[1] 'exit')[0].code = 1 }),
        @('update', '安裝紀錄不是恰好一份', { $s.Logs = @() }), @('update', '安裝紀錄不是恰好一份', { $s.Logs = @($s.Logs[0], $s.Logs[0]) }), @('update', '結束之前就開始', { $s.Logs[0].CreatedAt = 1499 }), @('update', '結束之前就開始', { $s.ExitedAt = 0 }), @('update', '安裝之前就重開', { $s.Launches[2].time = 1599 }),
        @('update', '參數不符', { $s.Commands[0].Line = $s.Commands[0].Line.Replace('/passive', '/quiet') }), @('update', '參數不符', { $s.Commands[0].Line = $s.Commands[0].Line.Replace($updateFolder, 'C:\other') }),
        @('update', 'MSIRESTARTMANAGERCONTROL 有不符的值', { $s.Logs[0].Lines = @('Property(S): MSIRESTARTMANAGERCONTROL = DisableShutdown') }), @('update', '沒有因參數停用', { $s.Logs[0].Lines += 'RESTART MANAGER: Session opened.' }),
        @('update', '預期 Installed', { (& $event $s.Launches[2] 'status')[0].finished.outcome = 'Unconfirmed' }), @('update', '領取了兩次', { $list = & $event $s.Launches[2] 'status'; $list[1].finished = $list[0].finished }), @('update', '沒有查詢兩次', { & $drop $s.Launches[2] 'status' }), @('update', '結果的版本', { (& $event $s.Launches[2] 'status')[0].finished.reopened = $null }),
        @('update', '可更新的安裝版', { (& $event $s.Launches[2] 'status')[0].edition = 'Portable' }), @('update', '個檔案，預期 1', { (& $event $s.Launches[2] 'status')[0].finished.leftover = 2 }), @('update', '不是預期的產品', { $m.Installed = $m.Fixtures.old }), @('update', '捷徑的目標', { $m.Extra.ShortcutTarget = '' }),
        @('cleanup-new', 'wrong-fingerprint.*updater 的結果', { (& $own $s 'wrong-fingerprint' 'updater').result = 'deleted' }), @('cleanup-new', '次數或順序', { $s.Launches[0].events = @($s.Launches[0].events | Where-Object { $_.event -cne 'pass' -or $_.pass -cne 'wrong-fingerprint' }) }),
        @('cleanup-new', 'expired.*updater 的結果', { $item = & $own $s 'expired' 'updater'; $item.result = 'kept'; $item.reason = 'NoEvidence' }), @('cleanup-new', '又出現', { (& $event $s.Launches[0] 'status')[1].finished = [pscustomobject]@{ outcome = 'Installed' } }),
        @('uninstall', '退出碼是 1603', { $s.ExitCode = 1603 }), @('uninstall', '還有安裝紀錄', { $m.Installed = $m.Fixtures.new }), @('uninstall', '使用者檔案', { $m.Sentinels = @('', '') }))
    $order = 'install-old', 'bad-signature', 'tampered', 'mismatched', 'leave-before-failure', 'failed-update', 'cleanup-old', 'leave-before-update', 'update', 'cleanup-new', 'uninstall'
    foreach ($case in $cases) {
        $target, $pattern, $change = $case
        $list = New-Object Collections.Generic.List[object]
        Assert-Refused "\A$target(：|（).*$pattern" { Invoke-HandoffSimulation -Steps $list -Fault { param($name, $s, $m) if ($name -ceq $target) { $null = . $change } } }
        Assert-That ($list.Count -eq [array]::IndexOf($order, $target)) "$target（$pattern）失敗後的步驟數是 $($list.Count)"
    }
    "（$($cases.Count) 種異常）"
}
Test-Case '逾時或結果不明時，之後不再有任何動作' {
    $order = 'install-old', 'bad-signature', 'tampered', 'mismatched', 'leave-before-failure', 'failed-update', 'cleanup-old', 'leave-before-update', 'update', 'cleanup-new', 'uninstall'
    $changes = @({ $s.TimedOut = $true }, { $s.TimedOut = $null }, { $s.PSObject.Properties.Remove('TimedOut') })
    foreach ($target in $order) {
        foreach ($change in $changes) {
            $kept = @{ Model = $null; Count = 0; Marker = ''; Hold = $false }
            $refused = $false
            try {
                $null = Invoke-HandoffSimulation -Fault {
                    param($name, $s, $m)
                    if ($name -ceq $target) { . $change; $kept.Model = $m; $kept.Count = $m.Trace.Count; $kept.Marker = $m.Marker; $kept.Hold = $m.Hold }
                }
            }
            catch { $refused = $true }
            $after = @($kept.Model.Trace | Select-Object -Skip $kept.Count)
            Assert-That ($refused -and $after.Count -eq 0) "$target：之後又執行了 $($after -join '、')"
            Assert-That ($kept.Model.Marker -ceq $kept.Marker -and $kept.Model.Hold -eq $kept.Hold) "$target：證據被更動"
            if ($target -ceq 'failed-update') { Assert-That ($kept.Hold -and $kept.Marker.Length -eq 64) '沒有模擬到需要保留的證據' }
        }
    }
    # 安裝程式要求或已開始重新開機，狀態同樣不明。
    foreach ($code in 1641, 3010) {
        $kept = @{ Model = $null; Count = 0 }
        Assert-Refused "退出碼是 $code" { Invoke-HandoffSimulation -Fault { param($name, $s, $m) if ($name -ceq 'install-old') { $s.ExitCode = $code; $kept.Model = $m; $kept.Count = $m.Trace.Count } } }
        Assert-That ($kept.Model.Trace.Count -eq $kept.Count) "$code：之後又執行了其他動作"
    }
    # 正常結束的失敗仍會復原：清除 hold、取走證據，並走完全部步驟。
    $model = Invoke-HandoffSimulation
    $start = $model.Trace.IndexOf('Hold')
    Assert-That ((@($model.Trace)[$start..($start + 4)] -join '|') -ceq 'Hold|Run|Hold|TakeMarker|State' -and -not $model.Hold -and $model.Marker -ceq '') "失敗後的順序不符：$($model.Trace -join '|')"
}
Test-Case '逾時後 hold 與交易證據的真實檔案原封不動' {
    foreach ($isLate in $true, $false) {
        Invoke-InFolder {
            param($folder)
            $local = $folder
            $data = Join-Path $folder 'FolderHelm'
            $marker = Join-Path $folder 'marker.exe'
            New-File $marker 'new program'
            $null = New-Item -ItemType Directory -Path (Join-Path $folder 'fha-probe')
            function Get-Hash([string]$Path) { if ([IO.File]::Exists($Path)) { (Get-FileHash -LiteralPath $Path).Hash.ToLowerInvariant() } else { '' } }
            $fixtures = New-HandoffFixtures
            foreach ($name in 'new', 'fail') { $fixtures.$name.ExeSha256 = Get-Hash $marker }
            $plan = [pscustomobject]@{ Fixtures = $fixtures }
            $real = New-HandoffDriver
            $refused = ''
            try {
                $null = Invoke-HandoffSimulation -Fixtures $fixtures -Replace @{ Hold = $real.Hold; TakeMarker = $real.TakeMarker } -Fault {
                    param($name, $s, $m)
                    # 模型的證據由真實檔案代替。
                    $m.Marker = ''
                    if ($name -ceq 'failed-update') { $s.TimedOut = $isLate; if (-not $isLate) { $s.Launches = @() } }
                }
            }
            catch { $refused = $_.Exception.Message }
            Assert-That ($refused.StartsWith('failed-update：')) "沒有停在失敗的更新：$refused"
            $hold = Join-Path $folder 'fha-probe\hold.txt'
            Assert-That ([IO.File]::Exists($hold) -eq $isLate -and [IO.File]::Exists($marker) -eq $isLate) "逾時＝$isLate：hold 或證據的狀態不符"
        }
    }
}
Test-Case '參數證據：正確才算證實，缺少或不完整為待驗，矛盾一律拒收' {
    $helper = New-Launch 'helper' 20 10 1200 '0.1.0' @()
    $judge = {
        param([scriptblock]$Change)
        $s = ConvertTo-Json (New-Seen @($helper) $true) -Depth 6 | ConvertFrom-Json
        $null = . $Change
        $proof = Get-ParameterEvidence 'x' $s $updateFolder
        "$($proof.Arguments) $($proof.RestartManager) $($proof.NoRestart)"
    }
    # 觀測的變化與預期的認定。
    $cases = @(
        @('已證實 已證實停用 已證實', {}), @('已證實 已證實停用 已證實', { $s.Logs[0].Lines += $s.Logs[0].Lines }), @('待驗 已證實停用 已證實', { $s.Commands = @() }),
        @('待驗 已證實停用 已證實', { $s.Commands[0].Path = '' }), @('待驗 已證實停用 已證實', { $s.Commands[0].Line = '' }), @('已證實 待驗 待驗', { $s.Logs[0].Lines = @() }), @('已證實 待驗 待驗', { $s.Logs[0].IsComplete = $false }),
        @('已證實 待驗 待驗', { $s.Logs[0].IsComplete = $null }), @('已證實 待驗 已證實', { $s.Logs[0].Lines = @($s.Logs[0].Lines | Where-Object { $_ -cne $disabledLine }) }),
        # 只看得到屬性，還不能證明重新啟動管理員真的停用；反過來也一樣。
        @('已證實 待驗 待驗', { $s.Logs[0].Lines = @('Property(C): MSIRESTARTMANAGERCONTROL = Disable') }), @('已證實 已證實停用 待驗', { $s.Logs[0].Lines = @($disabledLine) }),
        # 提到參數，但看不懂的行。
        @('已證實 待驗 待驗', { $s.Logs[0].Lines += 'Unknown message about REBOOT' }))
    foreach ($case in $cases) { $actual = & $judge $case[1]; Assert-That ($actual -ceq $case[0]) "認定是「$actual」，預期「$($case[0])」：$($case[1])" }
}
Test-Case '命令與紀錄的矛盾，使用者端與管理員端都拒收' {
    $fixtures = New-HandoffFixtures
    $changes = @(
        # 命令：程式、來源、數量、參數。
        @('不是系統的安裝程式', { $c.Name = 'other.exe'; $c.Path = $c.Path.Replace($leaf, 'other.exe'); $c.Line = $c.Line.Replace($leaf, 'other.exe') }), @('不是系統的安裝程式', { $c.Path = "C:\other\System32\$leaf" }), @('參數不符', { $c.Line = $c.Line.Replace($leaf, 'other.exe') }),
        @('參數不符', { $c.Line = $c.Line.Replace([Environment]::SystemDirectory, 'C:\other\System32') }), @('不是由交接程序', { $c.Parent = 10 }), @('不是由交接程序', { $c.Parent = $null }), @('2 個安裝程式', { $s.Commands += $s.Commands[0] }), @('參數不符', { $c.Line = $c.Line.Replace(' /norestart', '') }),
        @('參數不符', { $c.Line = $c.Line.Replace('=Disable', '=disable') }), @('參數不符', { $c.Line = $c.Line.Replace('=Disable', '=DisableShutdown') }), @('參數不符', { $c.Line += ' REBOOT=Force' }), @('參數不符', { $c.Line = $c.Line.Replace(' MSI', ' REBOOT=Force MSI') }), @('參數不符', { $c.Line += "`n" }), @('參數不符', { $c.Line = $c.Line.Replace('.msi"', '.msi.other"') }),
        # 紀錄：保留所有正確的行，另外加上一行相反的。
        @('REBOOT 有不符', { $l.Lines += 'Property(S): REBOOT = Force' }), @('REBOOT 有不符', { $l.Lines += 'Property(N): REBOOT = Force' }), @('REBOOT 有不符', { $l.Lines += 'Property(C): REBOOT = ReallySuppressX' }), @('REBOOT 有不符', { $l.Lines += 'Property(C): REBOOT = ' }),
        @('REBOOT 有不符', { $l.Lines += "PROPERTY CHANGE: Adding REBOOT property. Its value is 'Force'." }), @('REBOOT 有不符', { $l.Lines += "PROPERTY CHANGE: Modifying REBOOT property. Its current value is 'ReallySuppress'. Its new value: 'Force'." }),
        @('REBOOT 有不符', { $l.Lines += "PROPERTY CHANGE: Modifying REBOOT property. Its current value is 'Force'. Its new value: 'ReallySuppress'." }), @('REBOOT 有不符', { $l.Lines += 'Command Line: REBOOT=ReallySuppress REBOOT=Force' }), @('REBOOT 有不符', { $l.Lines += 'Command Line: REBOOT="Force" MSIRESTARTMANAGERCONTROL=Disable' }),
        @('移除或忽略', { $l.Lines += "PROPERTY CHANGE: Deleting REBOOT property. Its current value is 'ReallySuppress'." }), @('移除或忽略', { $l.Lines += 'Ignoring disallowed property MSIRESTARTMANAGERCONTROL' }),
        @('MSIRESTARTMANAGERCONTROL 有不符', { $l.Lines += 'Property(S): MSIRESTARTMANAGERCONTROL = DisableShutdown' }), @('MSIRESTARTMANAGERCONTROL 有不符', { $l.Lines += 'Command Line: MSIRESTARTMANAGERCONTROL=0' }),
        @('沒有因參數停用', { $l.Lines += 'RESTART MANAGER: Session opened.' }), @('沒有因參數停用', { $l.Lines += 'RESTART MANAGER: Session closed.' }), @('沒有因參數停用', { $l.Lines += 'RESTART MANAGER: Failed to shut down all applications. Error: 5' }),
        @('沒有因參數停用', { $l.Lines += $disabledLine.Replace('MSIRESTARTMANAGERCONTROL property', 'DisableAutomaticApplicationShutdown system policy') }), @('沒有核對', { $l.Omitted = 1 }), @('沒有核對', { $l.Omitted = $null }),
        # 紀錄不完整只會降為待驗，但已看到的矛盾仍要拒收。
        @('REBOOT 有不符', { $l.IsComplete = $false; $l.Lines += 'Property(S): REBOOT = Force' }))
    foreach ($position in 5, 8) {
        $wanted = @{ 5 = 'failed-update'; 8 = 'update' }[$position]
        foreach ($case in $changes) {
            $spoil = { param($s) $c = $s.Commands[0]; $l = $s.Logs[0]; $leaf = 'msi' + 'exec.exe'; $null = . $case[1] }
            Assert-Refused "\A$wanted：.*$($case[0])" { Invoke-HandoffSimulation -Fault { param($name, $s, $m) if ($name -ceq $wanted) { & $spoil $s } } }
            Assert-Refused "\A驗收失敗：$wanted：.*$($case[0])" { Assert-HandoffReport (New-HandoffReport { param($r) & $spoil $r.Steps[$position].Seen }) $fixtures $localPath }
        }
    }
    # 沒有取得證據不算失敗，但摘要必須寫明待驗，而且只寫認定。
    $report = New-HandoffReport { param($r) $r.Steps[8].Seen.Commands = @(); $r.Steps[8].Seen.Logs[0].Lines = @(); $r.Steps[5].Seen.Logs[0].IsComplete = $false }
    Assert-HandoffReport $report $fixtures $localPath
    $summary = (Get-HandoffSummary $report $fixtures) -join "`n"
    Assert-That ($summary.Contains('update 的安裝參數：命令列待驗；重新啟動管理員待驗；不重新開機待驗') -and $summary.Contains('failed-update 的安裝參數：命令列已證實；重新啟動管理員待驗；不重新開機待驗')) '摘要沒有標示待驗'
    Assert-That ($summary -cnotmatch 'REBOOT|RESTART MANAGER|Property|/passive') '摘要含有安裝紀錄的內容'
    "（$($changes.Count) 種矛盾，更新與回復各由兩端判定）"
}
Test-Case '整份安裝紀錄都會核對，過多、過長或不完整不會被略過' {
    $prefix = 'MSI (s) (5C:A0) [12:34:56:789]: '
    $good = @('=== Verbose logging started: 2026/12/28  1:02:03  Build type: SHIP UNICODE 5.00.10011.00  Calling process: x ===', ($prefix + 'Command Line: REBOOT=ReallySuppress MSIRESTARTMANAGERCONTROL=Disable CURRENTDIRECTORY="C:\Users\fha-0123abcd" CLIENTUILEVEL=2 AFTERREBOOT=1'),
        ($prefix + "PROPERTY CHANGE: Adding REBOOT property. Its value is 'ReallySuppress'."), ($prefix + $disabledLine), 'Property(S): REBOOT = ReallySuppress', 'Property(S): REBOOTPROMPT = S', 'Property(C): MSIRESTARTMANAGERCONTROL = Disable')
    $stop = '=== Verbose logging stopped: 2026/12/28  1:02:04 ==='
    $judge = {
        param([string[]]$Lines)
        $log = Select-InstallerLines ($Lines -join "`r`n") $profilePath 'fha-0123abcd'
        # 與正式流程相同，經過一次 JSON 轉換。
        $log = ConvertTo-Json $log -Compress | ConvertFrom-Json
        $proof = Get-ParameterEvidence 'x' ([pscustomobject]@{ Launches = @(); Commands = @(); Logs = @($log) }) $updateFolder
        "$($proof.RestartManager) $($proof.NoRestart)"
    }
    $noise = @(1..3000 | ForEach-Object { "Property(S): Other$_ = value" })
    Assert-That ((& $judge ($good + $noise + $good + $stop)) -ceq '已證實停用 已證實') '完整的長紀錄沒有認定'
    Assert-That ((& $judge ($good + $noise)) -ceq '待驗 待驗') '沒有結尾的紀錄仍認定生效'
    Assert-That ((& $judge ($good + 'Failed to grab mutex for logging. Some log might be lost. === ' + $stop)) -ceq '待驗 待驗') '漏寫的紀錄仍認定生效'
    Assert-That ((& $judge (@($good | Select-Object -Skip 1) + $stop)) -ceq '待驗 待驗') '沒有開頭的紀錄仍認定生效'
    $many = @(1..100 | ForEach-Object { "Note $_ about REBOOT" })
    foreach ($bad in 'Property(S): REBOOT = Force', ($prefix + 'Command Line: CURRENTDIRECTORY="C:\x" reboot=Force'), ($prefix + ('Command Line: CURRENTDIRECTORY="' + 'x' * 500 + '" REBOOT=Force')), ('Property(S): REBOOT = ReallySuppress' + ' ' * 300 + 'x'), ($prefix + 'RESTART MANAGER: Session opened.')) {
        # 排在任何數量或長度的上限之後，也不能漏掉。
        Assert-Refused '\Ax：' { & $judge ($good + $noise + $good * 20 + $bad + $stop) }
        Assert-Refused '\Ax：' { & $judge ($good + $many + $bad + $stop) }
    }
    Assert-Refused '沒有核對' { & $judge ($good + $many + $stop) }
    $log = Select-InstallerLines (($good + "Note about REBOOT in $profilePath by fha-0123abcd S-1-5-21-1-2-3-1001" + $stop) -join "`r`n") $profilePath 'fha-0123abcd'
    Assert-That (($log.Lines -join "`n") -cnotmatch 'fha-|S-1-5-21|CURRENTDIRECTORY|AFTERREBOOT') "摘錄含有帳號或無關的內容：$($log.Lines -join '；')"
    Assert-That ($log.Lines.Count -eq 6) "摘錄的行數不符：$($log.Lines -join '；')"
}
Test-Case '記下交接程序啟動的每一個程式，不因後來的查詢遺失' {
    $executable = "$appFolder\folderhelm.exe"
    $time = [DateTime]'2026-12-28'
    $make = { param($Id, $Name, $Path, $Line, $When = $time) [pscustomobject]@{ ProcessId = $Id; CreationDate = $When; Name = $Name; ExecutablePath = $Path; CommandLine = $Line } }
    $polls = New-Object Collections.Queue
    function Get-CimInstance { $next = $polls.Dequeue(); if ($next -is [string]) { throw $next }; $next }
    $seen = [pscustomobject]@{ Commands = @() }
    $look = { param($Found) $polls.Enqueue($Found); Add-Commands $seen 20; (@($seen.Commands | ForEach-Object { "$($_.Parent)/$($_.Name)/$($_.Path)/$($_.Line)" }) -join '|') }
    Assert-That ((& $look @()) -ceq '') '沒有程式卻有紀錄'
    # 剛啟動時讀不到內容，下一次補上，仍是同一個。
    Assert-That ((& $look @(& $make 5 'a.exe' $null $null)) -ceq '20/a.exe//') '沒有記下剛啟動的程式'
    Assert-That ((& $look @(& $make 5 'a.exe' 'X:\a.exe' 'a /i')) -ceq '20/a.exe/X:\a.exe/a /i') '沒有補上內容'
    foreach ($later in @((& $make 5 'a.exe' $null $null)), @(), '查詢失敗', @((& $make 6 'folderhelm.exe' $executable 'f')), @((& $make 6 'folderhelm.exe' $null $null))) { Assert-That ((& $look $later) -ceq '20/a.exe/X:\a.exe/a /i') '後來的查詢改變了證據' }
    # 內容改變、代碼重複使用、別處的同名程式，都另外記下，判定時因數量不符而拒收。
    $null = & $look @(& $make 5 'a.exe' 'X:\a.exe' 'a /x')
    $null = & $look @(& $make 5 'a.exe' 'X:\a.exe' 'a /i' $time.AddSeconds(1))
    $null = & $look @(& $make 7 'folderhelm.exe' 'X:\folderhelm.exe' 'f')
    Assert-That (@($seen.Commands).Count -eq 4) "記下了 $(@($seen.Commands).Count) 個，預期 4"
}
Test-Case '管理員端重新判定全部證據' {
    $fixtures = New-HandoffFixtures
    Assert-HandoffReport (New-HandoffReport) $fixtures $localPath
    $changes = @(
        { param($r) $r.Error = '失敗' }, { param($r) $r.Error = $null }, { param($r) $r.IsSettled = $false }, { param($r) $r.Steps[8].Seen.TimedOut = $true }, { param($r) $r.Steps[1].Seen.TimedOut = $null }, { param($r) $r.Steps[10].Result.TimedOut = $true }, { param($r) $r.LocalAppData = 'C:\Users\other\AppData\Local' }, { param($r) $r.Steps = @() },
        { param($r) $r.Steps = @($r.Steps | Select-Object -First 10) }, { param($r) $r.Steps = @($r.Steps[1], $r.Steps[0]) + $r.Steps[2..10] }, { param($r) $r.Steps[8].Seen.Launches = @($r.Steps[8].Seen.Launches[0..1]) },
        { param($r) $r.Steps[5].ReplacedBeforeFailure = '' }, { param($r) $r.Steps[9].Seen.Launches[0].events = @() }, { param($r) $r.Steps[0].State.Sentinels = @('', '') }, { param($r) $r.Steps[4].State.ExeSha256 = 'b' * 64 })
    foreach ($change in $changes) { Assert-Refused '驗收失敗' { Assert-HandoffReport (New-HandoffReport $change) $fixtures $localPath } }
    Assert-Refused '驗收失敗' { Assert-HandoffReport (New-HandoffReport) $fixtures '' }
    $summary = (Get-HandoffSummary (New-HandoffReport) $fixtures) -join "`n"
    Assert-That ($summary -cnotmatch 'fha-|C:\\|[ef]{32}') '摘要含有帳號、路徑或檔名'
    Assert-That ($summary.Contains('| update | app 0.1.0 → helper 0.1.0 → app 0.1.1 | 1 | 0.1.1 |') -and $summary.Contains('| expired | test | 6 個 4000 | 2 個 3700 | 4 個 300 |')) "摘要內容不符：$summary"
}
Test-Case '拒絕標示、金鑰或測資不符的測試包' {
    Assert-HandoffFixtures (New-HandoffFixtures)
    $changes = @(
        { param($f) $f.old, $f.new = $f.new, $f.old }, { param($f) $f.new.Comment = '' }, { param($f) $f.fail.InjectsFailure = $false }, { param($f) $f.new.InjectsFailure = $true }, { param($f) $f.new.ExeSha256 = $f.old.ExeSha256; $f.fail.ExeSha256 = $f.old.ExeSha256 },
        { param($f) $f.PublicKey = $f.ProductionKey }, { param($f) $f.PublicKey = '' }, { param($f) $f.Origin.PSObject.Properties.Remove('tampered') }, { param($f) $f.Origin.good.Files.'FolderHelm-0.1.1-x64.msi' = '8' * 64 }, { param($f) $f.Origin.fail.Files.PSObject.Properties.Remove('FolderHelm-update.json.sig') }, { param($f) $f.new.Size = 0 })
    foreach ($change in $changes) {
        $fixtures = New-HandoffFixtures
        & $change $fixtures
        Assert-Refused '測試包' { Assert-HandoffFixtures $fixtures }
    }
}

# ── 建置端：真實檔案 ──────────────────────────────

Test-Case '替換都有唯一的位置，正式原始碼沒有探針' {
    Invoke-InFolder {
        param($folder)
        $edits = @(Get-ProbeEdits)
        foreach ($file in @($edits | ForEach-Object { $_.File } | Sort-Object -Unique)) {
            $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent (Join-Path $folder $file))
            Copy-Item -LiteralPath (Join-Path $repository $file) -Destination (Join-Path $folder $file)
        }
        foreach ($edit in $edits) { Edit-Source $folder $edit.File $edit.Old $edit.New }
        $read = { param($name) [IO.File]::ReadAllText((Join-Path $folder $name)) }
        foreach ($name in 'src\update\download.rs', 'src\update\cleanup\startup.rs') { Assert-That ((& $read $name).Contains("`nconst ENABLED: bool = true;")) "$name 沒有啟用" }
        # 任何連線都在建立之前改到本機。
        $http = & $read 'src\update\http.rs'
        Assert-That ($http -cmatch 'pub fn open\(target: &Target\) -> Result<Self, CheckError> \{\n        let target = &super::probe::redirect\(target\);\n' -and [regex]::Matches($http, 'unsafe \{ WinHttpConnect|WinHttpConnect\(session').Count -eq 1) '連線沒有改到本機'
        # 已經替換過或出現兩次時都拒絕。
        Assert-Refused '唯一' { Edit-Source $folder 'src\update\download.rs' 'const ENABLED: bool = false;' 'x' }
        New-File (Join-Path $folder 'twice.txt') 'a b a'
        Assert-Refused '唯一' { Edit-Source $folder 'twice.txt' 'a' 'x' }
        # 新版的指紋：版本、長度與雜湊取自實測，另一份只差一個字元。
        $text = Get-HistoryText ([pscustomobject]@{ Version = '0.1.0'; Size = 123; SHA256 = '0' + 'a' * 63 })
        Assert-That ($text -ceq "pub(super) const RELEASES: &[Release] = &[Release::new(Version::new(0, 1, 0), 123, `"0$('a' * 63)`")];`npub(super) const WRONG: &[Release] = &[Release::new(Version::new(0, 1, 0), 123, `"1$('a' * 63)`")];") "指紋不符：$text"
        Edit-Source $folder 'src\update\cleanup\history.rs' (Get-HistoryText) $text
    }
    foreach ($file in @(Get-ChildItem -LiteralPath (Join-Path $repository 'src') -Recurse -File) + @(Get-Item -LiteralPath (Join-Path $repository 'Cargo.toml'), (Join-Path $packaging 'build.ps1'), (Join-Path $packaging 'sign-update.mjs'))) {
        $text = [IO.File]::ReadAllText($file.FullName)
        Assert-That ($text -cnotmatch 'fha-|handoff-probe|super::probe|install, probe|fn rehearse') "$($file.Name) 含有驗收專用的內容"
        Assert-That ($text -cnotmatch 'const ENABLED: bool = true') "$($file.Name) 已啟用更新"
    }
}
Test-Case '測試包只多出標示、紀錄與指定的變化' {
    Invoke-InFolder {
        param($folder)
        $payload = Join-Path $folder 'payload.bin'
        [IO.File]::WriteAllText($payload, 'FolderHelm handoff test')
        $plain = Join-Path $folder 'plain.msi'
        $null = New-FolderHelmPackage -Payload $payload -Version '0.1.1' -Destination $plain
        $read = {
            param($path)
            $database = [FolderHelm.Packaging.MsiDatabase]::OpenReadOnly($path)
            try {
                $rows = @(foreach ($table in $database.Query('SELECT `Name` FROM `_Tables`')) { foreach ($row in $database.Query("SELECT * FROM ``$table``")) { "$table $($row.Replace("`t", '|'))" } })
                [pscustomobject]@{ Rows = $rows; Code = $database.GetSummary(9) }
            }
            finally { $database.Dispose() }
        }
        $before = & $read $plain
        $comment = 'Property ARPCOMMENTS|同源測試版，不是正式發行檔'
        $log = 'Property MsiLogging|voicewarmup'
        $expected = @{
            old = @($comment); good = @($comment, $log); restart = @($comment, $log, 'InstallExecuteSequence ScheduleReboot||6500')
            slow = @($comment, $log, 'CustomAction WaitAcceptance|1058|LocalAppDataFolder|"[System64Folder]ping.exe" -n 120 127.0.0.1', 'InstallExecuteSequence WaitAcceptance||4001')
        }
        $codes = @($before.Code)
        foreach ($name in $expected.Keys) {
            $path = Join-Path $folder "$name.msi"
            if ($name -ceq 'old') { New-TestPackage $plain $path } else { New-TestPackage $plain $path -Logged -Queries $HandoffSets[$name] }
            $after = & $read $path
            $added = @($after.Rows | Where-Object { $before.Rows -cnotcontains $_ } | Sort-Object)
            Assert-That (($added -join "`n") -ceq (@($expected[$name] | Sort-Object) -join "`n") -and $after.Rows.Count -eq $before.Rows.Count + $added.Count) "$name 的變更不符：$($added -join '；')"
            $codes += $after.Code
        }
        Assert-That (@($codes | Sort-Object -Unique).Count -eq 5) 'PackageCode 重複'
        # 失敗測試包可以再加上標示。
        New-FailingPackage $plain (Join-Path $folder 'raw.msi')
        New-TestPackage (Join-Path $folder 'raw.msi') (Join-Path $folder 'fail.msi') -Logged
        Assert-That ((& $read (Join-Path $folder 'fail.msi')).Rows -ccontains 'InstallExecuteSequence FailAcceptance||4001') '失敗注入不見了'
    }
}
Test-Case '臨時金鑰只在簽署端的記憶體，壞測資都會被拒絕' {
    Invoke-InFolder {
        param($folder)
        $tools = Join-Path $folder 'packaging\windows'
        $keys = Join-Path $folder 'src\update\verify'
        $sets = Join-Path $folder 'sets'
        $null = New-Item -ItemType Directory -Path $tools, $keys, $sets
        Copy-Item -LiteralPath (Join-Path $packaging 'verify-update.mjs') -Destination $tools
        foreach ($set in $HandoffSets.Keys) {
            $null = New-Item -ItemType Directory -Path (Join-Path $sets $set)
            New-File (Join-Path $sets "$set\FolderHelm-0.1.1-x64.msi") "package $set"
        }
        # 沒有要求就不簽署，也不留下程序。
        $PSScriptRoot = $scripts
        $first = Start-Signer $tools $sets
        $process = [Diagnostics.Process]::GetProcessById($first.Process.Id)
        Stop-Signer $first
        Assert-That ($process.WaitForExit(5000)) '簽署端沒有結束'
        Assert-That (@(Get-ChildItem -LiteralPath $sets -Recurse -File).Count -eq 7) '沒有要求卻留下了檔案'
        $second = Start-Signer $tools $sets
        Assert-That ($first.PublicKey -cne $second.PublicKey) '沒有每次產生新的金鑰'
        [IO.File]::WriteAllText((Join-Path $keys 'production-public-key.hex'), $second.PublicKey)
        try { $signed = Complete-Signer $second } finally { Stop-Signer $second }
        Assert-That (@($signed.PSObject.Properties).Count -eq 7) '簽署的測資不完整'
        foreach ($set in $HandoffSets.Keys) {
            $files = @(Get-ChildItem -LiteralPath (Join-Path $sets $set) -File)
            Assert-That ($files.Count -eq 3) "$set 的檔案不符"
            foreach ($file in $files) { Assert-That ($signed.$set.Files.($file.Name) -ceq (Get-FileHash -LiteralPath $file.FullName).Hash.ToLowerInvariant()) "$set 的雜湊不符" }
            # 以已審的工具另外核對，不採信簽署端自己的檢查。
            $output = & {
                # Windows PowerShell 會把錯誤輸出當成失敗。
                $ErrorActionPreference = 'Continue'
                & node (Join-Path $tools 'verify-update.mjs') --tag v0.1.1 --folder (Join-Path $sets $set) 2>$null
            }
            $valid = $LASTEXITCODE -eq 0
            Assert-That ($valid -eq ($set -cnotin 'bad-signature', 'tampered')) "$set 的簽章結果不符：$output"
        }
        $source = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'handoff-sign.mjs'))
        Assert-That ($source -cnotmatch 'privateKey\.export|pkcs8|process\.env|https?:|fetch\(') '簽署端可能匯出私鑰或連線'
    }
}

# ── 使用者端：以無害的程式代替 FolderHelm ─────────────────

# 執行 Invoke-Probe 的實際內容。rundll32 沒有參數時立即結束；程序的紀錄由 $Setup 在要求送出時寫入。
function Invoke-ProbeFlow([string]$Folder, [scriptblock]$Setup, [scriptblock]$Running = { $false }) {
    $probe = Join-Path $Folder 'fha-probe'
    $null = New-Item -ItemType Directory -Path (Join-Path $probe 'events')
    $executable = Join-Path ([Environment]::SystemDirectory) 'rundll32.exe'
    $HandoffTimeout = 4000
    $QuietTime = 1000
    $plan = [pscustomobject]@{ Fixtures = New-HandoffFixtures }
    $script:settled = $true
    $script:attempted = @()
    $script:polls = 0
    $write = {
        param([string]$Name, [object[]]$Events)
        [IO.File]::WriteAllText((Join-Path $probe "events\$Name.jsonl"), (@($Events | ForEach-Object { ConvertTo-Json $_ -Compress -Depth 5 }) -join "`n") + "`n")
    }
    $begin = { param($Role, $Id, $Time) @{ event = 'start'; role = $Role; pid = $Id; parent = 0; time = $Time; version = '0.1.0'; exe = 'x'; sha256 = '' } }
    $end = @{ event = 'exit'; code = 0 }
    $script:listed = 0
    function Get-InstallerLogs { $script:listed++; @([IO.Directory]::GetFiles($Folder, 'MSI*.LOG')) }
    # 交接程序還在執行時查得到命令列，隨後才寫下結束的紀錄。
    function Get-CimInstance { if ($script:command) { & $write '2' @((& $begin 'helper' 3 3), $end); [pscustomobject]@{ ProcessId = 9; CreationDate = [DateTime]'2026-12-28'; Name = 'other.exe'; ExecutablePath = ''; CommandLine = $script:command } } }
    function New-File([string]$Path, [string]$Text) { [IO.File]::WriteAllText($Path, $Text); . $Setup }
    $script:command = ''
    function Test-Running { $script:polls++; & $Running $script:polls }
    & $write 'earlier' @((& $begin 'app' 1 1), $end)
    $seen = Invoke-Probe 'update' 'good'
    [pscustomobject]@{ Seen = $seen; Settled = $script:settled; Attempted = $script:attempted -join ','; Listed = $script:listed; Request = [IO.File]::ReadAllText((Join-Path $probe 'request.txt')) }
}
Test-Case '等所有程序結束並再觀察一段時間；逾時就保留' {
    Invoke-InFolder {
        param($folder)
        # 觀察期間才出現第二次重開，也要算進去。
        $result = Invoke-ProbeFlow $folder {
            $script:command = 'x /i'; & $write '2' @(& $begin 'helper' 3 3); & $write '3' @((& $begin 'app' 2 2), $end)
        } { param($count) if ($count -eq 3) { & $write '4' @((& $begin 'app' 4 4), $end); [IO.File]::WriteAllText((Join-Path $Folder 'MSI1.LOG'), "無關`r`nRESTART MANAGER: x`r`n") }; $false }
        Assert-That ($result.Seen.TimedOut -eq $false -and $result.Settled -and (@($result.Seen.Launches | ForEach-Object { $_.pid }) -join ',') -ceq '2,3,4') "觀測不符：$(@($result.Seen.Launches | ForEach-Object { $_.pid }) -join ',')"
        Assert-That ($result.Request -ceq 'update good' -and $result.Attempted -ceq "{$('B' * 36)}" -and $result.Seen.ExitedAt -gt 0) '要求或善後的範圍不符'
        Assert-That ((@($result.Seen.Commands | ForEach-Object { $_.Line }) -join '|') -ceq 'x /i') '沒有取得命令列'
        Assert-That (@($result.Seen.Logs).Count -eq 1 -and @($result.Seen.Logs[0].Lines).Count -eq 1) '安裝紀錄不符'
    }
    $cases = @(
        @('沒有任何紀錄', {}, { $false }), @('交接程序沒有結束紀錄', { & $write '2' @((& $begin 'app' 2 2), $end); & $write '3' @(& $begin 'helper' 3 3) }, { $false }),
        @('程序還在執行', { & $write '2' @((& $begin 'app' 2 2), $end) }, { $true }), @('紀錄不完整', { & $write '2' @((& $begin 'app' 2 2), $end); [IO.File]::WriteAllText((Join-Path $probe 'events\3.jsonl'), '{"event":"st') }, { $false }))
    foreach ($case in $cases) {
        Invoke-InFolder {
            param($folder)
            $result = Invoke-ProbeFlow $folder $case[1] $case[2]
            Assert-That ($result.Seen.TimedOut -and -not $result.Settled) "$($case[0])：沒有視為逾時"
            Assert-That ($result.Listed -eq 1 -and @($result.Seen.Logs).Count -eq 0) "$($case[0])：逾時後仍查看安裝紀錄"
        }
    }
}
Test-Case '交接中斷時不善後；已結束的失敗才移除本次的安裝' {
    # user.ps1 的實際敘述。handoff.ps1 換成立即失敗的替身。
    $all = @((Get-Script 'user.ps1').EndBlock.Statements | Where-Object { $_ -isnot [Management.Automation.Language.FunctionDefinitionAst] } | ForEach-Object { $_.Extent.Text })
    $from = [array]::IndexOf($all, '$steps = New-Object Collections.Generic.List[object]')
    foreach ($case in @($false, ''), @($true, 'new')) {
        Invoke-InFolder {
            param($folder)
            New-File (Join-Path $folder 'plan.json') '{"Handoff":true,"Fixtures":{}}'
            New-File (Join-Path $folder 'handoff.ps1') 'function New-HandoffDriver { @{} }; function Invoke-Handoff { $script:settled = $isDone; $script:attempted += "new"; $script:trace = @("app $profilePath"); throw "simulated" }'
            $isDone = $case[0]
            $calls = New-Object Collections.Generic.List[string]
            $script:settled = $true
            $script:attempted = @()
            $executable = 'X:\folderhelm.exe'
            $local = $localPath
            function Get-UserContext { New-Context }
            function Get-Products { foreach ($code in 'new', 'other') { [pscustomobject]@{ Code = $code; Version = '0.1.1'; IsPerUser = $true; ExePath = 'X:\folderhelm.exe' } } }
            function Uninstall-Product($Code) { $calls.Add($Code); [pscustomobject]@{ ExitCode = 0 } }
            $null = . ([scriptblock]::Create(($all[$from..($all.Count - 3)] -join "`n").Replace('$PSScriptRoot', '$folder')))
            Assert-That ($report.Error -ceq 'simulated' -and $report.IsSettled -eq $isDone -and ($calls -join ',') -ceq $case[1]) "善後不符：$($report.Error)；$($calls -join ',')"
            Assert-That (@($report.LogEvidence).Count -eq 1) '沒有回報經過'
        }
    }
}
Test-Case '管理員端以交接的規則判定，逾時同樣保留' {
    foreach ($case in @('正常', $true), @('逾時', $false), @('缺步驟', $false)) {
        Invoke-InFolder {
            param($folder)
            $report = switch ($case[0]) { '正常' { New-HandoffReport } '逾時' { $null } default { New-HandoffReport { param($r) $r.Steps = @($r.Steps | Select-Object -First 9) } } }
            $result = Invoke-RunFlow $folder -Report $report -Simulated (New-HandoffFixtures) -Handoff
            Assert-That ($result.Builder -ceq 'handoff-build.ps1' -and [bool]$result.Failure -ne $case[1]) "$($case[0])：$($result.Failure) $($result.Summary)"
            Assert-That ($result.Summary.Contains('**通過**') -eq $case[1] -and $result.Remains -eq ($case[0] -ceq '逾時')) "$($case[0])：$($result.Summary)"
        }
    }
}
Test-Case '腳本不自行安裝新版或重開，工作流程沒有輸入與成品' {
    $statements = @((Get-Script 'handoff.ps1').EndBlock.Statements | Where-Object { $_ -isnot [Management.Automation.Language.FunctionDefinitionAst] })
    Assert-That (@($statements | Where-Object { $_ -isnot [Management.Automation.Language.AssignmentStatementAst] }).Count -eq 0) 'handoff.ps1 載入時會執行動作'
    $calls = @((Get-Script 'handoff.ps1').FindAll({ param($node) $node -is [Management.Automation.Language.CommandAst] }, $true) | ForEach-Object { $_.Extent.Text })
    Assert-That ((@($calls | Where-Object { $_ -match '\A(Install-Fixture|Invoke-Installer|Start-Process)' }) -join '|') -ceq "Install-Fixture 'old' ''") '安裝了舊版以外的內容'
    $code = (Get-Script 'handoff.ps1').Extent.Text
    # 只有兩處啟動程序：簽署端，以及由使用者開啟的安裝版。
    Assert-That ([regex]::Matches($code, '\[Diagnostics\.Process\]::Start\(').Count -eq 2 -and [regex]::Matches($code, '\$start\.FileName = \$executable').Count -eq 1) '另外啟動了其他程式'
    $workflow = [IO.File]::ReadAllText((Join-Path $repository '.github\workflows\installer-acceptance.yml')) -replace '(?m)^\s*#.*$', ''
    Assert-That ($workflow -cnotmatch '\$\{\{|inputs|environment:|upload-artifact|write\b|schedule|pull_request|\bpush\b') '工作流程含有不允許的內容'
    Assert-That (@([regex]::Matches($workflow, 'run\.ps1 -Execute(.*)') | ForEach-Object { $_.Groups[1].Value.Trim() }) -join '|' -ceq '|-Handoff') '工作流程的兩個階段不符'
}
"全部通過：$($script:passed) 項"
