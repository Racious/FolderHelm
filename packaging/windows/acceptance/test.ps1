<#
.SYNOPSIS
離線測試實裝驗收的判斷規則。完全模擬：不執行安裝程式、不建立帳號，也不更改系統。
.DESCRIPTION
只有失敗注入的測試會產生 MSI 檔案並讀寫它的資料庫，檔案都在 target\tmp 下自建的資料夾，結束時移除。
#>
[CmdletBinding()]
param()
. (Join-Path $PSScriptRoot 'checks.ps1')
$packaging = Split-Path -Parent $PSScriptRoot
$repository = (Resolve-Path (Join-Path $packaging '..\..')).ProviderPath
Import-Module (Join-Path $packaging 'FolderHelm.Msi.psm1')

$script:passed = 0
function Test-Case([string]$Name, [scriptblock]$Body) {
    & $Body
    $script:passed++
    "通過：$Name"
}
function Assert-Refused([string]$Pattern, [scriptblock]$Body) {
    try { $null = & $Body } catch {
        Assert-That ($_.Exception.Message -match $Pattern) "錯誤訊息不符「$Pattern」：$($_.Exception.Message)"
        return
    }
    throw "應該拒絕卻通過：$Pattern"
}

function New-Facts([hashtable]$Changes = @{}) {
    $facts = @{
        GITHUB_ACTIONS = 'true'; GITHUB_SERVER_URL = 'https://github.com'; GITHUB_REPOSITORY = 'Racious/FolderHelm'
        GITHUB_REF = 'refs/heads/main'; GITHUB_EVENT_NAME = 'workflow_dispatch'; GITHUB_SHA = 'a' * 40; Head = 'a' * 40
        GITHUB_WORKFLOW_REF = 'Racious/FolderHelm/.github/workflows/installer-acceptance.yml@refs/heads/main'
        RUNNER_ENVIRONMENT = 'github-hosted'; RUNNER_OS = 'Windows'; RUNNER_ARCH = 'X64'; ImageOS = 'win22'
        GITHUB_WORKSPACE = 'D:\a\FolderHelm\FolderHelm'; Repository = 'D:\a\FolderHelm\FolderHelm'
        Build = 20348; IsServer = $true; IsAdministrator = $true; IsClean = $true
    }
    foreach ($name in $Changes.Keys) { $facts[$name] = $Changes[$name] }
    $facts
}

$userSid = 'S-1-5-21-1-2-3-1001'
$profilePath = 'C:\Users\fha-0123abcd'
$localPath = "$profilePath\AppData\Local"
function New-Context([hashtable]$Changes = @{}) {
    $context = @{
        Sid = $userSid; ExpectedSid = $userSid; AdministratorSid = 'S-1-5-21-1-2-3-500'; Name = 'fha-0123abcd'
        Groups = @('S-1-1-0', 'S-1-5-32-545', 'S-1-16-8192'); RegisteredProfile = $profilePath
        LocalAppData = $localPath; LocalAppDataVariable = $localPath
        CanWriteLocalAppData = $true; CanWriteKit = $false; CanReadWork = $false; RunnerVariables = @()
    }
    foreach ($name in $Changes.Keys) { $context[$name] = $Changes[$name] }
    [pscustomobject]$context
}

function New-Fixtures {
    $fixtures = [ordered]@{}
    $number = 1
    foreach ($name in 'old', 'new', 'fail', 'same') {
        $version = if ($name -ceq 'old') { '0.1.0' } else { '0.1.1' }
        $fixtures[$name] = [pscustomobject]@{
            Name = 'FolderHelm'; Version = $version; ProductCode = Get-ProductCode $version
            UpgradeCode = '{3C13EFFA-8184-4503-BB56-F4DB6BA31CFA}'; PackageCode = "{$number}"
            InjectsFailure = $name -ceq 'fail'; Sha256 = "$number" * 64
            ExeSha256 = $(if ($name -ceq 'old') { 'a' } else { 'b' }) * 64
        }
        $number++
    }
    # 與正式流程相同，經過一次 JSON 轉換。
    ConvertTo-Json ([pscustomobject]$fixtures) -Depth 5 | ConvertFrom-Json
}

# 安裝程式的模型。$Fault 是在指定步驟套用的異常，收到「步驟名稱、結果、模型」後直接修改。
function Invoke-Simulation([scriptblock]$Fault = {}, $Fixtures = (New-Fixtures), $Steps = (New-Object Collections.Generic.List[object])) {
    $model = @{ Installed = $null; Marker = ''; Sentinels = @('', ''); Extra = @{}; Step = 0; Touchable = $true; Fixtures = $Fixtures }
    $names = @($ExpectedSteps | ForEach-Object { $_.Split('=')[0] })
    $result = { param([int]$Code, [string]$Log) [pscustomobject]@{ TimedOut = $false; ExitCode = $Code; Seconds = 1; Log = $Log } }
    $finish = {
        param($Result)
        $null = & $Fault $names[$model.Step] $Result $model
        $model.Step++
        $Result
    }
    Invoke-Acceptance $Fixtures @{
        Prepare = { $model.Sentinels = @(('c' * 64), ('d' * 64)) }
        State = {
            $item = $model.Installed
            $state = @{
                Products = @(); Entries = @(); MachineEntries = 0; HasFolder = $false; Files = @(); ExpectedExe = 'X:\folderhelm.exe'
                ExeSha256 = ''; HasShortcut = $false; ShortcutTarget = ''; HasInstallerKey = $false; HasMarker = [bool]$model.Marker; Sentinels = $model.Sentinels
            }
            if ($item) {
                $state.Products = @([pscustomobject]@{ Code = $item.ProductCode; Version = $item.Version; IsPerUser = $true; ExePath = 'X:\folderhelm.exe' })
                $state.Entries = @([pscustomobject]@{ Code = $item.ProductCode; Version = $item.Version })
                $state.HasFolder = $true; $state.Files = @('folderhelm.exe'); $state.ExeSha256 = $item.ExeSha256
                $state.HasShortcut = $true; $state.ShortcutTarget = 'X:\folderhelm.exe'; $state.HasInstallerKey = $true
            }
            foreach ($name in $model.Extra.Keys) { $state[$name] = $model.Extra[$name] }
            [pscustomobject]$state
        }
        Install = {
            param($Name, $Property)
            $package = $Fixtures.$Name
            $outcome = if ($Property -ceq 'ALLUSERS=1') { & $result 1603 $AllUsersRefusal }
            elseif ($model.Installed -and [version]$model.Installed.Version -gt [version]$package.Version) { & $result 1603 $DowngradeRefusal }
            elseif ($model.Installed -and $model.Installed.ProductCode -ceq $package.ProductCode) { & $result 1638 '' }
            elseif ($package.InjectsFailure) { $model.Marker = $package.ExeSha256; & $result 1603 '' }
            else { $model.Installed = $package; & $result 0 '' }
            & $finish $outcome
        }
        Uninstall = {
            param($Code)
            if ($model.Installed.ProductCode -cne $Code) { throw '解除安裝了別的產品' }
            $model.Installed = $null
            & $finish (& $result 0 '')
        }
        TakeMarker = { $model.Marker; $model.Marker = '' }
        MakeExeLookModified = { $model.Touchable }
    } $Steps
}

function New-Report([scriptblock]$Change = {}) {
    $steps = New-Object Collections.Generic.List[object]
    Invoke-Simulation -Steps $steps
    $report = [pscustomobject]@{ Error = ''; IsSettled = $true; LocalAppData = $localPath; Steps = $steps.ToArray(); Cleaned = ''; LogEvidence = @() }
    $report = ConvertTo-Json $report -Depth 5 | ConvertFrom-Json
    $null = & $Change $report
    $report
}

Test-Case '入口只接受 main 上手動啟動的 GitHub 代管執行機' {
    Assert-Runner (New-Facts)
    $cases = @(
        @{ GITHUB_ACTIONS = $null }, @{ GITHUB_REF = 'refs/heads/dev' }, @{ GITHUB_REF = 'refs/tags/main' }, @{ GITHUB_REPOSITORY = 'other/FolderHelm' },
        @{ GITHUB_REPOSITORY = 'racious/folderhelm' }, @{ GITHUB_EVENT_NAME = 'push' }, @{ GITHUB_EVENT_NAME = 'pull_request' },
        @{ RUNNER_ENVIRONMENT = 'self-hosted' }, @{ RUNNER_ENVIRONMENT = $null }, @{ GITHUB_SERVER_URL = 'https://example.com' },
        @{ GITHUB_WORKFLOW_REF = 'Racious/FolderHelm/.github/workflows/verify.yml@refs/heads/main' }, @{ ImageOS = 'win25' },
        @{ Build = 26300; IsServer = $false }, @{ Build = 26100 }, @{ IsServer = $false }, @{ IsAdministrator = $false },
        @{ Head = 'b' * 40 }, @{ GITHUB_SHA = ''; Head = '' }, @{ IsClean = $false }, @{ Repository = 'C:\other' }, @{ Repository = ''; GITHUB_WORKSPACE = '' })
    foreach ($case in $cases) { Assert-Refused '拒絕執行' { Assert-Runner (New-Facts $case) } }
}
Test-Case '只在臨時標準使用者自己的設定檔安裝' {
    Assert-UserContext (New-Context)
    $admin = 'S-1-5-21-1-2-3-500'
    $cases = @(
        @{ Sid = $admin }, @{ Sid = $admin; ExpectedSid = $admin }, @{ Sid = 'S-1-5-18'; ExpectedSid = 'S-1-5-18' }, @{ Name = 'runneradmin' },
        @{ Groups = @('S-1-5-32-544', 'S-1-16-8192') }, @{ Groups = @('S-1-5-32-545', 'S-1-16-12288') }, @{ Groups = @('S-1-5-32-545') },
        @{ LocalAppData = 'C:\Users\runneradmin\AppData\Local' }, @{ LocalAppDataVariable = 'C:\Users\runneradmin\AppData\Local' },
        @{ RegisteredProfile = 'C:\Users\runneradmin' }, @{ RegisteredProfile = '' }, @{ RegisteredProfile = 'C:\Users\TEMP' },
        @{ CanWriteLocalAppData = $false }, @{ CanWriteKit = $true }, @{ CanReadWork = $true }, @{ RunnerVariables = @('GITHUB_TOKEN') })
    foreach ($case in $cases) { Assert-Refused '拒絕安裝' { Assert-UserContext (New-Context $case) } }
}
Test-Case '拒絕放錯、重複或沒有注入失敗的測試包' {
    Assert-Fixtures (New-Fixtures)
    $changes = @(
        { param($f) $f.old, $f.new = $f.new, $f.old }, { param($f) $f.fail, $f.new = $f.new, $f.fail }, { param($f) $f.same = $f.new },
        { param($f) $f.old = $f.new }, { param($f) $f.new.UpgradeCode = '{3C13EFFA-8184-4503-BB56-F4DB6BA31CFB}' },
        { param($f) $f.new.Name = 'Other' }, { param($f) $f.new.ProductCode = $f.old.ProductCode }, { param($f) $f.new.ExeSha256 = $f.old.ExeSha256 },
        { param($f) $f.fail.ExeSha256 = 'e' * 64 }, { param($f) $f.old.Sha256 = '' }, { param($f) $f.same.PackageCode = $f.new.PackageCode },
        { param($f) $f.fail.InjectsFailure = $false })
    foreach ($change in $changes) {
        $fixtures = New-Fixtures
        & $change $fixtures
        Assert-Refused '測試包|兩版' { Assert-Fixtures $fixtures }
    }
}
Test-Case '完整流程：乾淨、裝舊版、失敗後回復、升級、兩種拒絕、解除' {
    $steps = New-Object Collections.Generic.List[object]
    Invoke-Simulation -Steps $steps
    $actual = @($steps | ForEach-Object { "$($_.Name)=$($_.ExitCode):$($_.Installed):$($_.Version)" }) -join ' '
    $expected = 'all-users=1603:0: install-old=0:1:0.1.0 failed-upgrade=1603:1:0.1.0 upgrade=0:1:0.1.1 downgrade=1603:1:0.1.1 same-version=1638:1:0.1.1 uninstall=0:0:'
    Assert-That ($actual -ceq $expected) "流程不符：$actual"
    Assert-That ($steps[2].ExeSha256 -ceq 'a' * 64 -and $steps[2].ReplacedBeforeFailure -ceq 'b' * 64) '失敗與回復的證據不符'
}
Test-Case '任何一步的證據不足都不通過，而且立即停止' {
    $two = { param($code) [pscustomobject]@{ Code = $code; Version = '0.1.1'; IsPerUser = $true; ExePath = 'X:\folderhelm.exe' } }
    # 步驟、預期原因、異常。
    $cases = @(
        @('all-users', '沒有本套件的拒絕說明', { $r.Log = '' }), @('all-users', '還有安裝紀錄', { $m.Installed = $f.old }),
        @('all-users', '還有程式', { $m.Extra.HasFolder = $true }), @('all-users', '所有使用者', { $m.Extra.MachineEntries = 1 }),
        @('install-old', '1625', { $r.ExitCode = 1625 }), @('install-old', '重新開機', { $r.ExitCode = 3010 }), @('install-old', '重新開機', { $r.ExitCode = 1641 }),
        @('install-old', '逾時', { $r.TimedOut = $true }), @('install-old', '安裝紀錄不是', { $m.Installed = $null }),
        @('install-old', '捷徑', { $m.Extra.ShortcutTarget = 'X:\other.exe' }), @('install-old', '缺少捷徑', { $m.Extra.HasShortcut = $false }), @('install-old', '目標不符', { $m.Extra.ShortcutTarget = '' }), @('install-old', '缺少捷徑', { $m.Extra.HasShortcut = $null }),
        @('all-users', '還有程式', { $m.Extra.HasShortcut = $null }), @('all-users', '還有程式', { $m.Extra.HasFolder = $null }), @('all-users', '失敗注入', { $m.Extra.HasMarker = $null }), @('install-old', '位置不符', { $m.Extra.ExpectedExe = 'Y:\folderhelm.exe' }),
        @('install-old', '內容不符', { $m.Extra.Files = @('folderhelm.exe', 'other.txt') }), @('install-old', '登錄', { $m.Extra.HasInstallerKey = $false }),
        @('failed-upgrade', '無法證明', { $m.Marker = '' }), @('failed-upgrade', '無法證明', { $m.Marker = 'a' * 64 }),
        @('failed-upgrade', '不是預期的產品', { $m.Installed = $f.new }), @('failed-upgrade', '安裝紀錄不是', { $m.Installed = $null }),
        @('failed-upgrade', '退出碼是 0', { $r.ExitCode = 0 }), @('failed-upgrade', '雜湊不符', { $m.Extra.ExeSha256 = 'b' * 64 }),
        @('upgrade', '安裝紀錄不是', { $m.Extra.Products = @((& $two $f.old.ProductCode), (& $two $f.new.ProductCode)) }),
        @('upgrade', '安裝紀錄不是', { $m.Extra.Entries = @((& $two $f.old.ProductCode), (& $two $f.new.ProductCode)) }),
        @('upgrade', '雜湊不符', { $m.Extra.ExeSha256 = 'a' * 64 }), @('upgrade', '使用者檔案', { $m.Sentinels = @(('c' * 64), '') }),
        @('upgrade', '重新開機', { $r.ExitCode = 3010 }), @('downgrade', '沒有本套件的拒絕說明', { $r.Log = $AllUsersRefusal }),
        @('downgrade', '不是預期的產品', { $m.Installed = $f.old }), @('downgrade', '退出碼是 0', { $r.ExitCode = 0 }),
        @('same-version', '退出碼是 0', { $r.ExitCode = 0 }), @('same-version', '退出碼是 1603', { $r.ExitCode = 1603 }),
        @('uninstall', '還有安裝紀錄', { $m.Installed = $f.new }), @('uninstall', '還有程式', { $m.Extra.HasShortcut = $true }),
        @('uninstall', '使用者檔案', { $m.Sentinels = @('', ('d' * 64)) }), @('uninstall', '逾時', { $r.TimedOut = $true }))
    foreach ($case in $cases) {
        $target, $pattern, $change = $case
        $steps = New-Object Collections.Generic.List[object]
        $fault = {
            param($name, $r, $m)
            $f = $m.Fixtures
            if ($name -ceq $target) { $null = . $change }
        }
        Assert-Refused "\A$target：.*$pattern" { Invoke-Simulation -Fault $fault -Steps $steps }
        $before = @($ExpectedSteps | ForEach-Object { $_.Split('=')[0] }).IndexOf($target)
        Assert-That ($steps.Count -eq $before) "$target 失敗後的步驟數是 $($steps.Count)"
    }
    Assert-Refused '修改時間' { Invoke-Simulation -Fault { param($name, $r, $m) $m.Touchable = $false } }
}
Test-Case '管理員端重新判定回報，不採信缺漏或矛盾的內容' {
    $fixtures = New-Fixtures
    Assert-Report (New-Report) $fixtures $localPath
    $changes = @(
        { param($r) $r.Error = '失敗' }, { param($r) $r.Error = $null }, { param($r) $r.IsSettled = $false }, { param($r) $r.LocalAppData = 'C:\Users\runneradmin\AppData\Local' },
        { param($r) $r.Steps = @($r.Steps | Select-Object -First 6) }, { param($r) $r.Steps = @() }, { param($r) $r.Steps = @($r.Steps[1], $r.Steps[0]) + $r.Steps[2..6] },
        { param($r) $r.Steps[5].ExitCode = 0 }, { param($r) $r.Steps[3].ExeSha256 = 'a' * 64 }, { param($r) $r.Steps[2].ReplacedBeforeFailure = '' },
        { param($r) $r.Steps[2].Version = '0.1.1' }, { param($r) $r.Steps[6].Installed = 1 })
    foreach ($change in $changes) { Assert-Refused '驗收失敗' { Assert-Report (New-Report $change) $fixtures $localPath } }
    Assert-Refused '驗收失敗' { Assert-Report (New-Report) $fixtures '' }
}
# 在 target\tmp 自建一個資料夾執行，結束時移除。
function Invoke-InFolder([scriptblock]$Body) {
    $folder = New-WorkFolder (New-Item -ItemType Directory -Force -Path (Join-Path $repository 'target\tmp')).FullName
    try { & $Body $folder } finally { Remove-Tree $folder }
}
function New-Shortcut([string]$Path, [string]$Target) {
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($Path)
    if ($Target) { $link.TargetPath = $Target }
    $link.Save()
}
function Get-Script([string]$File) { [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $File), [ref]$null, [ref]$null) }
# 取出腳本裡的函式，原樣載入。$PSScriptRoot 改為測試用的資料夾。
function Get-Functions([string]$File, [string[]]$Names) {
    $found = @((Get-Script $File).EndBlock.Statements | Where-Object { $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -cin $Names })
    Assert-That ($found.Count -eq $Names.Count) "$File 缺少要測試的函式"
    [scriptblock]::Create(($found | ForEach-Object { $_.Extent.Text.Replace('$PSScriptRoot', '$kit') }) -join "`n")
}

# 執行 run.ps1 在環境核對之後的實際敘述。帳號與權限改為模擬，資料夾則真的建立與移除。
# $Change 收到「目前的動作、資料夾」，可以拋出錯誤或改變內容。
function Invoke-RunFlow([string]$Folder, [scriptblock]$Change = {}, $Report = (New-Report), $Simulated = (New-Fixtures), [switch]$Handoff) {
    $stub = Join-Path $Folder 'stub'
    $null = New-Item -ItemType Directory -Force -Path $stub
    foreach ($name in 'build-fixtures.ps1', 'handoff-build.ps1') {
        [IO.File]::WriteAllText((Join-Path $stub $name), "param(`$Repository, `$Work, `$Kit) `$built.Add('$name'); `$simulatedFixtures", (New-Object Text.UTF8Encoding $false))
    }
    foreach ($name in 'user.ps1', 'checks.ps1') { [IO.File]::WriteAllText((Join-Path $stub $name), 'stub') }
    # 驗收交接時會載入它，因此使用實際的檔案。
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'handoff.ps1') -Destination $stub
    $built = New-Object Collections.Generic.List[string]
    $calls = New-Object Collections.Generic.List[string]
    $simulatedFixtures = $Simulated
    $simulatedTag = '0123abcd' + 'e' * 24
    $target = Join-Path $Folder 'fha-0123abcd'
    $facts = @{ Repository = $repository }
    $account = [pscustomobject]@{ Name = 'fha-0123abcd'; SID = [pscustomobject]@{ Value = $userSid } }
    function Protect-Folder($Path) { $calls.Add('protect'); $null = & $Change 'protect' $target }
    function New-LocalUser { $calls.Add('create'); $null = & $Change 'create' $target; $account }
    function Add-LocalGroupMember { $null = & $Change 'group' $target }
    function Get-LocalGroupMember { }
    function New-RandomPassword { 'simulated' }
    function New-FolderRule { }
    function Get-Acl { $rules = New-Object PSObject; $rules | Add-Member ScriptMethod AddAccessRule { } -PassThru }
    function Set-Acl { }
    function Get-InstallPolicy { '未設定' }
    function Get-ProfilePath { $profilePath }
    function Invoke-AsUser { $calls.Add('run'); $null = & $Change 'run' $target; $Report }
    function Remove-TestUser { $calls.Add('remove-user') }
    function Write-Summary([string[]]$Lines) { $summary.AddRange($Lines) }
    $summary = New-Object Collections.Generic.List[string]
    $statements = @((Get-Script 'run.ps1').EndBlock.Statements | Where-Object { $_ -isnot [Management.Automation.Language.FunctionDefinitionAst] })
    Assert-That ($statements[5].Extent.Text -ceq "`$tag = [guid]::NewGuid().ToString('N')") 'run.ps1 的結構不符'
    $text = '$tag = $simulatedTag' + "`n" + (($statements[6..($statements.Count - 1)] | ForEach-Object { $_.Extent.Text.Replace('$PSScriptRoot', '$stub').Replace('$env:RUNNER_TEMP', '$Folder') }) -join "`n")
    $failure = ''
    try { $null = . ([scriptblock]::Create($text)) } catch { $failure = $_.Exception.Message }
    [pscustomobject]@{ Calls = $calls -join ','; Failure = $failure; Summary = $summary -join "`n"; Builder = $built -join ','; Remains = Test-Present $target }
}

# 執行 user.ps1 的實際敘述。安裝程式、安裝紀錄與登錄改為模擬，檔案與捷徑則真的建立在測試資料夾。
# $Fault 收到「第幾次執行、結果、模型」，可以直接修改。
function Invoke-UserFlow([string]$Folder, [scriptblock]$Setup = {}, [scriptblock]$Fault = {}) {
    $kit = Join-Path $Folder 'kit'
    $local = Join-Path $Folder 'local'
    $null = New-Item -ItemType Directory -Path $kit, $local, (Join-Path $local 'Programs')
    $installFolder = Join-Path $local 'Programs\FolderHelm'
    $executable = Join-Path $installFolder 'folderhelm.exe'
    $marker = Join-Path $local $MarkerName
    $logs = Join-Path $local 'fha-logs'
    $data = Join-Path $local 'FolderHelm'
    $shortcut = Join-Path $Folder 'FolderHelm.lnk'
    $sentinelFiles = @((Join-Path $data 'update.json'), (Join-Path $Folder '使用者檔案 哨兵.txt'))
    $fixtures = New-Fixtures
    foreach ($name in 'old', 'new', 'fail', 'same') {
        $package = Join-Path $kit "$name.msi"
        [IO.File]::WriteAllText($package, "package $name")
        $content = if ($name -ceq 'old') { 'exe old' } else { 'exe new' }
        [IO.File]::WriteAllText((Join-Path $kit "$name.exe"), $content)
        $fixtures.$name.Sha256 = (Get-FileHash -LiteralPath $package).Hash.ToLowerInvariant()
        $fixtures.$name.ExeSha256 = (Get-FileHash -LiteralPath (Join-Path $kit "$name.exe")).Hash.ToLowerInvariant()
    }
    [IO.File]::WriteAllText((Join-Path $kit 'plan.json'), (ConvertTo-Json ([pscustomobject]@{ Handoff = $false; Fixtures = $fixtures }) -Depth 5))
    $script:settled = $true
    $script:attempted = @()
    $model = @{ Installed = $null; ExePath = $executable; Copies = 1; Calls = New-Object Collections.Generic.List[string]; Fixtures = $fixtures }
    $put = {
        param($Item, [string]$Source)
        $null = New-Item -ItemType Directory -Force -Path $installFolder
        [IO.File]::Copy((Join-Path $kit "$Source.exe"), $executable, $true)
        [IO.File]::SetLastWriteTimeUtc($executable, [IO.File]::GetCreationTimeUtc($executable).AddSeconds(-1))
        New-Shortcut $shortcut $executable
        $model.Installed = $Item
    }
    . (Get-Functions 'user.ps1' @('Get-Hash', 'Get-State', 'Install-Fixture', 'Uninstall-Product'))
    function Get-UserContext { New-Context }
    function Test-InstallerKey { $null -ne $model.Installed }
    function Get-Entries([string]$Key) {
        if ($Key -clike 'HKCU:*' -and $model.Installed) { [pscustomobject]@{ Code = $model.Installed.ProductCode; Version = $model.Installed.Version } }
    }
    function Get-Products {
        foreach ($copy in @(1..$model.Copies | Where-Object { $model.Installed })) { [pscustomobject]@{ Code = $model.Installed.ProductCode; Version = $model.Installed.Version; IsPerUser = $true; ExePath = $model.ExePath } }
    }
    function Invoke-Installer([string]$Arguments) {
        $code, $log = 0, ''
        if ($Arguments -cmatch '\A/x (.+)\z') {
            $model.Calls.Add('x')
            Assert-That ($model.Installed.ProductCode -ceq $Matches[1]) '解除安裝了別的產品'
            [IO.Directory]::Delete($installFolder, $true)
            [IO.File]::Delete($shortcut)
            $model.Installed = $null
        }
        else {
            Assert-That ($Arguments -cmatch '\A/i ".+\\(\w+)\.msi" (.*)\z') "參數不符：$Arguments"
            $name = $Matches[1]
            $model.Calls.Add($name)
            $item = $fixtures.$name
            if ($Matches[2]) { $code, $log = 1603, $AllUsersRefusal }
            elseif ($model.Installed -and [version]$model.Installed.Version -gt [version]$item.Version) { $code, $log = 1603, $DowngradeRefusal }
            elseif ($model.Installed -and $model.Installed.ProductCode -ceq $item.ProductCode) { $code = 1638 }
            elseif ($item.InjectsFailure) { [IO.File]::Copy((Join-Path $kit 'new.exe'), $marker, $true); $code = 1603 }
            else { & $put $item $name }
        }
        $result = [pscustomobject]@{ TimedOut = $false; ExitCode = $code; Seconds = 1; Log = $log }
        $null = & $Fault $model.Calls.Count $result $model
        # 與正式函式相同：逾時就不再視為已結束。
        if ($result.TimedOut) { $script:settled = $false }
        $result
    }
    $null = & $Setup
    $statements = @((Get-Script 'user.ps1').EndBlock.Statements | Where-Object { $_ -isnot [Management.Automation.Language.FunctionDefinitionAst] } | ForEach-Object { $_.Extent.Text })
    $first = [array]::IndexOf($statements, '$steps = New-Object Collections.Generic.List[object]')
    Assert-That ($first -gt 0 -and $statements[-1] -ceq 'if ($failure) { exit 1 }' -and $statements[-2].StartsWith("'FHA-RESULT:'")) 'user.ps1 的結構不符'
    $null = . ([scriptblock]::Create(($statements[$first..($statements.Count - 3)] -join "`n").Replace('$PSScriptRoot', '$kit')))
    [pscustomobject]@{
        Error = $report.Error; IsSettled = $report.IsSettled; Steps = $report.Steps.Count; Calls = $model.Calls -join ','
        Cleaned = $report.Cleaned; Sentinels = @($sentinelFiles | ForEach-Object { Test-Present $_ }) -join ','; HasLogs = Test-Present $logs
    }
}

Test-Case '新檔與暫存資料夾絕不覆寫，也只移除自己建立的' {
    Invoke-InFolder {
        param($folder)
        $tag = [guid]::NewGuid().ToString('N')
        $file = Join-Path $folder 'user.txt'
        New-File $file 'original'
        Assert-Refused '.' { New-File $file 'changed' }
        Assert-That ([IO.File]::ReadAllText($file) -ceq 'original') '覆寫了既有檔案'
        $owned = Join-Path $folder 'fha-0123abcd'
        New-OwnedFolder $owned $tag
        Assert-Refused '已經存在' { New-OwnedFolder $owned $tag }
        Assert-Refused '標記不符' { Remove-OwnedFolder $owned $folder 'other' }
        # 檢查之後才出現的同名資料夾也不能沿用。
        $late = Join-Path $folder 'late'
        $null = New-Item -ItemType Directory -Path $late
        & {
            function Test-Present { $false }
            Assert-Refused '.' { New-OwnedFolder $late $tag }
        }
        Assert-That (@([IO.Directory]::GetFileSystemEntries($late)).Count -eq 0) '寫入了既有的資料夾'
        Assert-Refused '預期的位置' { Remove-OwnedFolder $owned (Split-Path -Parent $folder) $tag }
        Assert-Refused '預期的位置' { Remove-OwnedFolder "$owned\..\..\fha-0123abcd" $folder $tag }
        Assert-Refused '名稱不符' { Remove-OwnedFolder $folder (Split-Path -Parent $folder) $tag }
        # 資料夾裡的連結：只移除連結，目標不變。
        $outside = Join-Path $folder 'outside'
        New-OwnedFolder $outside $tag
        $null = New-Item -ItemType Junction -Path (Join-Path $owned 'link') -Target $outside
        Remove-OwnedFolder $owned $folder $tag
        Assert-That (-not (Test-Present $owned) -and [IO.File]::ReadAllText((Join-Path $outside $OwnerName)) -ceq $tag) '沒有移除，或進入了連結的目標'
        # 資料夾本身被換成連結，連標記都相符也不移除。
        $null = New-Item -ItemType Junction -Path $owned -Target $outside
        Assert-Refused '換成連結' { Remove-OwnedFolder $owned $folder $tag }
        Assert-Refused '換成連結' { Assert-ProfileFolder $owned $folder 'fha-0123abcd' }
        Assert-That (Test-Present (Join-Path $outside $OwnerName)) '更動了連結的目標'
        [IO.Directory]::Delete($owned)
    }
    Assert-ProfileFolder 'C:\Users\fha-0123abcd.HOST' 'C:\Users' 'fha-0123abcd'
    foreach ($path in 'C:\Users\fha-0123abcde', 'C:\Users\runneradmin', 'C:\Other\fha-0123abcd', 'C:\Users\fha-0123abcd\..\runneradmin') {
        Assert-Refused '不移除' { Assert-ProfileFolder $path 'C:\Users' 'fha-0123abcd' }
    }
}
Test-Case '管理員端只清理確定由本次建立的資源' {
    # 說明、預期的呼叫、資料夾是否留下、預期的訊息、變化。
    $cases = @(
        @('正常', 'protect,create,run,remove-user', $false, '', {}),
        @('權限設定失敗', 'protect', $false, '模擬失敗', { if ($action -ceq 'protect') { throw '模擬失敗' } }),
        @('建立帳號失敗', 'protect,create', $false, '模擬失敗', { if ($action -ceq 'create') { throw '模擬失敗' } }),
        @('加入群組失敗', 'protect,create,remove-user', $false, '模擬失敗', { if ($action -ceq 'group') { throw '模擬失敗' } }),
        @('執行中斷', 'protect,create,run', $true, '沒有清理', { if ($action -ceq 'run') { throw '模擬失敗' } }),
        @('標記被更動', 'protect,create,run,remove-user', $true, '標記不符', { if ($action -ceq 'run') { [IO.File]::WriteAllText((Join-Path $target $OwnerName), 'other') } }))
    foreach ($case in $cases) {
        $label, $calls, $remains, $message, $effect = $case
        Invoke-InFolder {
            param($folder)
            $result = Invoke-RunFlow $folder { param($action, $target) . $effect }
            Assert-That ($result.Builder -cin '', 'build-fixtures.ps1') "$label：建置了別的測試包"
            Assert-That ($result.Calls -ceq $calls -and $result.Remains -eq $remains) "$label：$($result.Calls)，留下 $($result.Remains)；$($result.Summary)"
            Assert-That ([bool]$result.Failure -eq [bool]$message -and $result.Summary.Contains($(if ($message) { $message } else { '**通過**' }))) "$label：$($result.Summary)"
        }
    }
    foreach ($report in $null, (New-Report { param($r) $r.IsSettled = $false })) {
        Invoke-InFolder {
            param($folder)
            $result = Invoke-RunFlow $folder -Report $report
            Assert-That ($result.Calls -ceq 'protect,create,run' -and $result.Remains -and $result.Failure) "逾時後仍清理：$($result.Calls)"
        }
    }
    Invoke-InFolder {
        param($folder)
        $existing = Join-Path $folder 'fha-0123abcd'
        $null = New-Item -ItemType Directory -Path $existing
        New-File (Join-Path $existing 'user.txt') 'original'
        $result = Invoke-RunFlow $folder
        Assert-That ($result.Calls -ceq '' -and $result.Failure -and $result.Summary.Contains('已經存在') -and -not $result.Summary.Contains('清理')) "撞名後仍繼續：$($result.Calls)"
        Assert-That (@(Get-ChildItem -LiteralPath $existing -Force).Count -eq 1 -and [IO.File]::ReadAllText((Join-Path $existing 'user.txt')) -ceq 'original') '更動了原有的資料夾'
    }
}
Test-Case '移除帳號前核對名稱、說明與設定檔位置' {
    $user = [pscustomobject]@{ Name = 'fha-0123abcd'; SID = [pscustomobject]@{ Value = $userSid } }
    . (Get-Functions 'run.ps1' @('Remove-TestUser'))
    function Get-ProfilesFolder { 'C:\Users' }
    function Get-ProfilePath { if (-not $state.Removed) { $state.Folder } }
    function Get-CimInstance { [pscustomobject]@{ Id = 1 } }
    function Remove-CimInstance { $state.Calls += 'profile '; $state.Removed = $true }
    function Remove-LocalUser { $state.Calls += 'user' }
    function Get-LocalUser($SID) { if ($SID) { [pscustomobject]@{ Name = 'fha-0123abcd'; Description = $state.Description; SID = $user.SID } } }
    foreach ($case in @('tag', $profilePath, 'profile user'), @('other', $profilePath, ''), @('tag', 'C:\Users\runneradmin', ''), @('tag', 'C:\Other\fha-0123abcd', ''), @('tag', '', 'user')) {
        $state = @{ Description = $case[0]; Folder = $case[1]; Calls = ''; Removed = $false }
        if ($case[2]) { Remove-TestUser $user 'tag' } else { Assert-Refused '不移除' { Remove-TestUser $user 'tag' } }
        Assert-That ($state.Calls -ceq $case[2]) "呼叫不符：$($state.Calls)"
    }
}
Test-Case '使用者端不更動原有的安裝與檔案，只善後本次的安裝' {
    Invoke-InFolder {
        param($folder)
        $result = Invoke-UserFlow $folder
        Assert-That ($result.Error -ceq '' -and $result.Steps -eq 7 -and $result.Calls -ceq 'old,old,fail,new,old,same,x' -and $result.Cleaned -ceq '' -and $result.Sentinels -ceq 'True,True') "正常流程不符：$($result.Error) $($result.Calls)"
    }
    # 起點不乾淨：不呼叫安裝程式，不寫入任何檔案，原有內容不變。
    $existing = @(
        @('安裝紀錄', { & $put $fixtures.old 'old' }), @('安裝紀錄', { & $put $fixtures.new 'new' }),
        @('使用者檔案', { $null = New-Item -ItemType Directory -Path $data; New-File $sentinelFiles[0] 'original' }), @('使用者檔案', { New-File $sentinelFiles[1] 'original' }),
        @('失敗注入', { New-File $marker 'original' }), @('捷徑', { New-Shortcut $shortcut '' }), @('捷徑', { New-Shortcut $shortcut $env:ComSpec }), @('程式', { $null = New-Item -ItemType Directory -Path $installFolder }))
    foreach ($case in $existing) {
        Invoke-InFolder {
            param($folder)
            $snapshot = { @(Get-ChildItem -LiteralPath $folder -Recurse -Force | ForEach-Object { "$($_.FullName) $(if (-not $_.PSIsContainer) { (Get-FileHash -LiteralPath $_.FullName).Hash })" }) -join "`n" }
            $before = @{}
            $result = Invoke-UserFlow $folder { . $case[1]; $before.Files = & $snapshot }
            Assert-That ($result.Error -cmatch "\A起點：.*$($case[0])" -and $result.Calls -ceq '' -and $result.Cleaned -ceq '') "$($case[0])：$($result.Error) $($result.Calls)"
            Assert-That ((& $snapshot) -ceq $before.Files) "$($case[0])：更動了原有的檔案"
        }
    }
    # 只有偏好資料夾時，準備階段拒絕，內容不變。
    Invoke-InFolder {
        param($folder)
        $result = Invoke-UserFlow $folder { $null = New-Item -ItemType Directory -Path $data; New-File (Join-Path $data 'other.json') 'original' }
        Assert-That ($result.Error -and $result.Calls -ceq '' -and $result.Sentinels -ceq 'False,False' -and [IO.File]::ReadAllText((Join-Path $folder 'local\FolderHelm\other.json')) -ceq 'original') '寫入了原有的偏好資料夾'
    }
    # 預期原因、是否全部結束、預期的呼叫、異常。
    $faults = @(
        @('1625', $true, 'old', { if ($n -eq 1) { $r.ExitCode = 1625 } }), @('逾時', $false, 'old,old', { if ($n -eq 2) { $r.TimedOut = $true } }),
        @('1602', $true, 'old,old,x', { if ($n -eq 2) { $r.ExitCode = 1602 } }), @('退出碼是 5', $true, 'old,old,fail,new,x', { if ($n -eq 4) { $r.ExitCode = 5 } }),
        @('位置不符', $true, 'old,old', { if ($n -eq 2) { $m.ExePath = 'C:\other\folderhelm.exe' } }), @('無法證明', $true, 'old,old,fail,x', { if ($n -eq 3) { [IO.File]::WriteAllText($marker, 'other') } }),
        @('1602', $false, 'old,old,x', { if ($n -eq 2) { $r.ExitCode = 1602 } elseif ($n -eq 3) { $r.TimedOut = $true } }),
        @('不是預期', $true, 'old,old', { if ($n -eq 2) { $m.Installed = $m.Fixtures.new } }),
        @('恰好一筆', $false, 'old,old,x', { if ($n -eq 2) { $m.Copies = 2 } elseif ($n -eq 3) { $r.TimedOut = $true } }),
        @('捷徑', $true, 'old,old,fail,new,old,same,x', { if ($n -eq 7) { New-Shortcut $shortcut '' } }), @('缺少捷徑', $true, 'old,old,x', { if ($n -eq 2) { [IO.File]::Delete($shortcut) } }),
        @('捷徑的目標', $true, 'old,old,x', { if ($n -eq 2) { New-Shortcut $shortcut $env:ComSpec } }), @('捷徑的目標', $true, 'old,old,x', { if ($n -eq 2) { [IO.File]::Delete($shortcut); New-Shortcut $shortcut '' } }))
    foreach ($case in $faults) {
        Invoke-InFolder {
            param($folder)
            $result = Invoke-UserFlow $folder -Fault { param($n, $r, $m) . $case[3] }
            Assert-That ($result.Error -cmatch $case[0] -and $result.IsSettled -eq $case[1] -and $result.Calls -ceq $case[2]) "$($case[0])：$($result.Error)；$($result.Calls)；$($result.IsSettled)"
        }
    }
}
Test-Case '輸出的紀錄不含帳號、路徑與其他內容' {
    $log = "無關的內容 PASSWORD`r`nProduct: FolderHelm -- $profilePath\x S-1-5-21-1-2-3-1001 fha-0123abcd`r`nMainEngineThread is returning 1603`r`n" + "Note: 1: 1708 $('x' * 500)"
    $lines = @(Select-LogEvidence $log $profilePath 'fha-0123abcd')
    Assert-That ($lines.Count -eq 3 -and $lines[2].Length -eq 200) '挑選的行數或長度不符'
    Assert-That (($lines -join "`n") -cnotmatch 'PASSWORD|fha-|S-1-5-21') '含有不該輸出的內容'
}
Test-Case '只改 folderhelm 自己的版本' {
    foreach ($name in 'Cargo.toml', 'Cargo.lock') {
        $text = [IO.File]::ReadAllText((Join-Path $repository $name))
        $changed = Set-ManifestVersion $text '9.8.7'
        $before, $after = $text.Split("`n"), $changed.Split("`n")
        $different = @(0..($before.Count - 1) | Where-Object { $before[$_] -cne $after[$_] })
        Assert-That ($before.Count -eq $after.Count -and $different.Count -eq 1 -and $after[$different[0]] -ceq 'version = "9.8.7"') "$name 的變更不符"
    }
    Assert-Refused '唯一' { Set-ManifestVersion 'name = "other"' '0.1.0' }
}
Test-Case '拒絕說明與套件資料表一致' {
    $table = [IO.File]::ReadAllText((Join-Path $packaging 'tables\LaunchCondition.idt'))
    foreach ($text in $AllUsersRefusal, $DowngradeRefusal) { Assert-That ($table.Contains($text)) "資料表沒有：$text" }
}
Test-Case '失敗注入排在放入新檔之後，並留下當時的執行檔' {
    $root = New-WorkFolder (New-Item -ItemType Directory -Force -Path (Join-Path $repository 'target\tmp')).FullName
    try {
        $payload = Join-Path $root 'payload.bin'
        [IO.File]::WriteAllText($payload, 'FolderHelm acceptance test')
        $good = Join-Path $root 'new.msi'
        $bad = Join-Path $root 'fail.msi'
        $null = New-FolderHelmPackage -Payload $payload -Version '0.1.1' -Destination $good
        New-FailingPackage $good $bad
        $read = {
            param($path)
            $database = [FolderHelm.Packaging.MsiDatabase]::OpenReadOnly($path)
            try {
                $tables = @($database.Query('SELECT `Name` FROM `_Tables`') | Sort-Object)
                $rows = @{}
                foreach ($table in $tables) { $rows[$table] = @($database.Query("SELECT * FROM ``$table``")) }
                @{ Tables = $tables; Rows = $rows; PackageCode = $database.GetSummary(9) }
            }
            finally { $database.Dispose() }
        }
        $before, $after = (& $read $good), (& $read $bad)
        Assert-That ($before.PackageCode -cne $after.PackageCode) '沿用了 PackageCode'
        Assert-That (@($after.Tables | Where-Object { $before.Tables -cnotcontains $_ }) -join ',' -ceq 'CustomAction') '多出其他資料表'
        foreach ($table in $before.Tables) {
            $added = @($after.Rows[$table] | Where-Object { $before.Rows[$table] -cnotcontains $_ })
            $expected = if ($table -ceq 'InstallExecuteSequence') { "FailAcceptance`t`t4001" } else { '' }
            Assert-That (($added -join ';') -ceq $expected -and $after.Rows[$table].Count -eq $before.Rows[$table].Count + [int][bool]$expected) "資料表 $table 的變更不符"
        }
        $action = $after.Rows['CustomAction'][0].Split("`t")
        Assert-That ($after.Rows['CustomAction'].Count -eq 1 -and $action[1] -ceq '1058' -and $action[2] -ceq 'LocalAppDataFolder') '注入的動作不符'
        # 由安裝程式填入的欄位換成測試路徑，直接執行同一段命令。
        $local = Join-Path $root '含 空白'
        $null = New-Item -ItemType Directory -Path $local
        $command = $action[3].Replace('[System64Folder]', "$([Environment]::SystemDirectory)\").Replace('[#FolderHelmExe]', $payload).Replace('[LocalAppDataFolder]', "$local\")
        Assert-That (-not $command.Contains('[') -and $command -cmatch '\A"([^"]+)" (.+)\z') "命令格式不符：$command"
        $process = Start-Process -FilePath $Matches[1] -ArgumentList $Matches[2] -WindowStyle Hidden -Wait -PassThru
        Assert-That ($process.ExitCode -eq 1) "命令的退出碼是 $($process.ExitCode)"
        Assert-That ((Get-FileHash (Join-Path $local $MarkerName)).Hash -ceq (Get-FileHash $payload).Hash) '留下的證據不符'
    }
    finally { Remove-Item -LiteralPath $root -Recurse -Force }
}
Test-Case '腳本先核對環境，而且沒有危險的指令' {
    $commands = @{}
    foreach ($file in Get-ChildItem -LiteralPath $PSScriptRoot -Filter '*.ps1') {
        $errors = $null
        $tree = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$null, [ref]$errors)
        Assert-That ($errors.Count -eq 0) "$($file.Name) 有語法錯誤"
        $commands[$file.Name] = @($tree.FindAll({ param($node) $node -is [Management.Automation.Language.CommandAst] }, $true))
        if ($file.Name -ceq 'test.ps1') { continue }
        $names = @($commands[$file.Name] | ForEach-Object { $_.GetCommandName() })
        foreach ($banned in 'Restart-Computer', 'Stop-Computer', 'Stop-Service', 'Set-Service', 'Stop-Process', 'taskkill', 'shutdown', 'Invoke-Expression',
            'Remove-Item', 'Invoke-WebRequest', 'Invoke-RestMethod', 'Set-ItemProperty', 'New-ItemProperty', 'Set-ExecutionPolicy', 'reg') {
            Assert-That ($names -notcontains $banned) "$($file.Name) 使用了 $banned"
        }
        # 去掉註解後再找文字。
        $code = $tree.Extent.Text -replace '(?s)<#.*?#>', '' -replace '(?m)^\s*#.*$', ''
        Assert-That ($code -notmatch 'Win32_Product\b|\.Kill\(|secrets|ConvertFrom-SecureString|SecureStringToBSTR') "$($file.Name) 含有不允許的內容"
        Assert-That (($code -match 'msiexec') -eq ($file.Name -ceq 'user.ps1')) "$($file.Name) 不該（或應該）執行安裝程式"
        Assert-That (($names -contains 'New-LocalUser') -eq ($file.Name -ceq 'run.ps1')) "$($file.Name) 不該（或應該）建立帳號"
    }
    # 核對必須恰好在這些位置。只比較先後不夠：核對整行消失時也會通過。
    $top = {
        param($file)
        $tree = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $file), [ref]$null, [ref]$null)
        @($tree.EndBlock.Statements | Where-Object { $_ -isnot [Management.Automation.Language.FunctionDefinitionAst] })
    }
    $statements = & $top 'run.ps1'
    $first = @($statements[1..4] | ForEach-Object { ($_.Extent.Text -split '\r?\n')[0] }) -join '|'
    Assert-That ($first -ceq '$UserTimeout = 40 * 60 * 1000|$facts = Get-RunnerFacts|Assert-Runner $facts|if (-not $Execute) {') "run.ps1 的開頭不符：$first"
    Assert-That ($statements[4].Extent.Text -cmatch '\n    return\r?\n\}\z') 'run.ps1 沒有加 -Execute 時沒有結束'
    $attempt = @(& $top 'user.ps1' | Where-Object { $_ -is [Management.Automation.Language.TryStatementAst] })
    Assert-That ($attempt.Count -eq 1) 'user.ps1 的結構不符'
    $first = @($attempt[0].Body.Statements[1..2] | ForEach-Object { ($_.Extent.Text -split '\r?\n')[0] }) -join '|'
    Assert-That ($first -ceq 'Assert-UserContext (Get-UserContext $plan)|if ($plan.Handoff -eq $true) {') "user.ps1 的開頭不符：$first"
    # 兩種驗收只能擇一執行，預設是安裝程式本身。
    $branch = $attempt[0].Body.Statements[2]
    $chosen = @($branch.Clauses[0].Item2.Statements | ForEach-Object { $_.Extent.Text }) -join '|'
    Assert-That ($chosen -ceq ". (Join-Path `$PSScriptRoot 'handoff.ps1')|Invoke-Handoff `$plan.Fixtures (New-HandoffDriver) `$steps") "user.ps1 的交接驗收不符：$chosen"
    $chosen = @($branch.ElseClause.Statements | ForEach-Object { ($_.Extent.Text -split '\r?\n')[0] }) -join '|'
    Assert-That ($branch.Clauses.Count -eq 1 -and $attempt[0].Body.Statements.Count -eq 3 -and $chosen -ceq 'Invoke-Acceptance $plan.Fixtures @{') "user.ps1 的安裝驗收不符：$chosen"
    # 頂層在核對之前只能有設定值，不可呼叫會安裝或寫入的函式。
    foreach ($statement in & $top 'user.ps1') {
        if ($statement -eq $attempt[0] -or $statement.Extent.StartOffset -ge $attempt[0].Extent.StartOffset) { break }
        Assert-That ($statement.Extent.Text -cnotmatch 'Install|Invoke-|New-Item|WriteAll|Get-State' -or $statement.Extent.Text -cmatch '\A\$(InstallTimeout|installFolder|executable) = ') "user.ps1 在核對前執行：$($statement.Extent.Text)"
    }
}
"全部通過：$($script:passed) 項"
