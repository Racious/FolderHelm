<#
.SYNOPSIS
在 GitHub 代管的一次性執行機上，以臨時的標準使用者實際安裝、升級與解除安裝測試包。
.DESCRIPTION
只能由 .github\workflows\installer-acceptance.yml 手動啟動；其他環境一律在做任何事之前拒絕。
不加 -Execute 時只檢查環境。不要在自己的電腦執行。

預設驗收安裝程式本身；加上 -Handoff 則驗收程式自己的更新交接與清理。兩者各用一個新的帳號與資料夾。
#>
[CmdletBinding()]
param([switch]$Execute, [switch]$Handoff)
. (Join-Path $PSScriptRoot 'checks.ps1')

$UserTimeout = 40 * 60 * 1000

function Get-RunnerFacts {
    $facts = @{}
    foreach ($name in 'GITHUB_ACTIONS', 'GITHUB_SERVER_URL', 'GITHUB_REPOSITORY', 'GITHUB_REF', 'GITHUB_EVENT_NAME',
        'GITHUB_WORKFLOW_REF', 'GITHUB_SHA', 'GITHUB_WORKSPACE', 'RUNNER_ENVIRONMENT', 'RUNNER_OS', 'RUNNER_ARCH', 'ImageOS') {
        $facts[$name] = [Environment]::GetEnvironmentVariable($name)
    }
    $windows = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    $facts['Build'] = [int]$windows.CurrentBuildNumber
    $facts['IsServer'] = $windows.InstallationType -like 'Server*'
    $principal = New-Object Security.Principal.WindowsPrincipal ([Security.Principal.WindowsIdentity]::GetCurrent())
    $facts['IsAdministrator'] = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).ProviderPath
    $facts['Repository'] = $repository
    $facts['Head'] = [string](& git -C $repository rev-parse HEAD)
    $changes = & git -C $repository --no-optional-locks status --porcelain
    # 查詢失敗時同樣沒有輸出，不能當成乾淨。
    $facts['IsClean'] = $LASTEXITCODE -eq 0 -and -not $changes
    $facts
}

# 只有管理員與系統可以存取；不繼承上層的權限。
function Protect-Folder([string]$Path) {
    $security = New-Object Security.AccessControl.DirectorySecurity
    $security.SetAccessRuleProtection($true, $false)
    foreach ($sid in 'S-1-5-18', 'S-1-5-32-544', [Security.Principal.WindowsIdentity]::GetCurrent().User.Value) {
        $security.AddAccessRule((New-FolderRule $sid 'FullControl'))
    }
    Set-Acl -LiteralPath $Path -AclObject $security
}
function New-FolderRule([string]$Sid, [string]$Rights) {
    New-Object Security.AccessControl.FileSystemAccessRule (New-Object Security.Principal.SecurityIdentifier $Sid), $Rights, 'ContainerInherit, ObjectInherit', 'None', 'Allow'
}

# 直接寫入 SecureString，不產生明文字串，也不輸出。
function New-RandomPassword {
    $letters = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789'
    $password = New-Object Security.SecureString
    foreach ($character in 'aA1!'.ToCharArray()) { $password.AppendChar($character) }
    $random = [Security.Cryptography.RandomNumberGenerator]::Create()
    $buffer = New-Object byte[] 1
    try {
        while ($password.Length -lt 40) {
            $random.GetBytes($buffer)
            # 捨去會造成分布不均的值。
            if ($buffer[0] -lt $letters.Length * 4) { $password.AppendChar($letters[$buffer[0] % $letters.Length]) }
        }
    }
    finally { $random.Dispose() }
    $password.MakeReadOnly()
    $password
}

# 以測試帳號執行 kit 內唯讀的 user.ps1，環境取自該帳號自己的設定檔。
function Invoke-AsUser([string]$Name, [Security.SecureString]$Password, [string]$Kit) {
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $start.Arguments = "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$(Join-Path $Kit 'user.ps1')`""
    $start.WorkingDirectory = $Kit
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.Domain = [Environment]::MachineName
    $start.UserName = $Name
    $start.Password = $Password
    $start.LoadUserProfile = $true
    $process = [Diagnostics.Process]::Start($start)
    $output = $process.StandardOutput.ReadToEndAsync()
    $null = $process.StandardError.ReadToEndAsync()
    # 逾時不強制結束，執行機隨工作結束銷毀。
    if (-not $process.WaitForExit($UserTimeout)) { return $null }
    # 沒有結束的安裝程式可能還握著輸出，不能無限等待。
    if (-not $output.Wait(30000)) { return $null }
    $lines = @($output.Result -split '\r?\n' | Where-Object { $_ -cmatch '\AFHA-RESULT:[A-Za-z0-9+/=]+\z' })
    if ($lines.Count -ne 1) { throw "測試帳號沒有回報結果（退出碼 $($process.ExitCode)）" }
    [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($lines[0].Substring(11))) | ConvertFrom-Json
}

function Get-ProfilePath([string]$Sid) {
    $key = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$Sid"
    if (-not (Test-Path -LiteralPath $key)) { return }
    $path = (Get-ItemProperty -LiteralPath $key).ProfileImagePath
    Assert-That ([bool]$path) '設定檔的紀錄沒有路徑'
    $path
}
function Get-ProfilesFolder { (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList').ProfilesDirectory }
function Get-InstallPolicy {
    try { $value = [Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\SOFTWARE\Policies\Microsoft\Windows\Installer', 'DisableMSI', $null) } catch { return '讀取失敗' }
    if ($null -eq $value) { '未設定' } else { [string]$value }
}

# 只移除這次建立的帳號與設定檔，逐項核對後才刪除。
function Remove-TestUser($User, [string]$Tag) {
    $sid = $User.SID.Value
    $current = Get-LocalUser -SID $sid
    Assert-That ($current.Name -ceq $User.Name -and $current.Description -ceq $Tag) '測試帳號與建立時不同，不移除'
    $folder = Get-ProfilePath $sid
    if ($folder) {
        Assert-ProfileFolder $folder (Get-ProfilesFolder) $User.Name
        for ($attempt = 1; ; $attempt++) {
            $loaded = @(Get-CimInstance Win32_UserProfile -Filter "SID = '$sid'")
            if ($loaded.Count -eq 0) { break }
            Assert-That ($loaded.Count -eq 1) '設定檔不是唯一的'
            # 程序剛結束時，設定檔可能還沒卸載。
            try { $loaded[0] | Remove-CimInstance; break } catch { if ($attempt -ge 10) { throw } }
            Start-Sleep -Seconds 3
        }
    }
    Remove-LocalUser -SID $sid
    Assert-That (-not (Get-LocalUser | Where-Object { $_.SID.Value -ceq $sid })) '測試帳號沒有移除'
    Assert-That (-not (Get-ProfilePath $sid) -and -not ($folder -and (Test-Present $folder))) '設定檔沒有移除'
}

function Write-Summary([string[]]$Lines) {
    $Lines
    if ($env:GITHUB_STEP_SUMMARY) { [IO.File]::AppendAllLines($env:GITHUB_STEP_SUMMARY, $Lines, (New-Object Text.UTF8Encoding $false)) }
}

$facts = Get-RunnerFacts
Assert-Runner $facts
if (-not $Execute) {
    '環境符合。加上 -Execute 才會執行。'
    return
}

$tag = [guid]::NewGuid().ToString('N')
# 名稱要短：建置產物的路徑很深。
$root = Join-Path $env:RUNNER_TEMP "fha-$($tag.Substring(0, 8))"
$work = Join-Path $root 'work'
$kit = Join-Path $root 'kit'
$user = $null
# 建立成功才算本次的資料夾；撞名時不可清理別人的內容。
$ownsRoot = $false
# 只有確定沒有安裝程式還在執行，才清理帳號。
$settled = $true
$problems = New-Object Collections.Generic.List[string]
try {
    New-OwnedFolder $root $tag
    $ownsRoot = $true
    Protect-Folder $root
    $null = New-Item -ItemType Directory -Path $work, $kit
    $policy = Get-InstallPolicy
    if ($Handoff) { . (Join-Path $PSScriptRoot 'handoff.ps1') }
    $builder = if ($Handoff) { 'handoff-build.ps1' } else { 'build-fixtures.ps1' }
    $fixtures = & (Join-Path $PSScriptRoot $builder) -Repository $facts['Repository'] -Work $work -Kit $kit
    foreach ($name in 'user.ps1', 'checks.ps1', 'handoff.ps1') { Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $kit }

    $password = New-RandomPassword
    $user = New-LocalUser -Name "fha-$($tag.Substring(0, 8))" -Password $password -Description $tag -AccountExpires (Get-Date).AddHours(3) -UserMayNotChangePassword
    # Users 群組提供登入權限；另外確認不是管理員。
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $user.SID.Value
    Assert-That (-not (Get-LocalGroupMember -SID 'S-1-5-32-544' | Where-Object { $_.SID.Value -ceq $user.SID.Value })) '測試帳號是管理員'
    $plan = [pscustomobject]@{
        UserSid = $user.SID.Value
        AdministratorSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        Handoff = $Handoff.IsPresent
        Fixtures = $fixtures
    }
    [IO.File]::WriteAllText((Join-Path $kit 'plan.json'), (ConvertTo-Json $plan -Depth 8), (New-Object Text.UTF8Encoding $false))
    $security = Get-Acl -LiteralPath $kit
    $security.AddAccessRule((New-FolderRule $user.SID.Value 'ReadAndExecute'))
    Set-Acl -LiteralPath $kit -AclObject $security

    $settled = $false
    $report = Invoke-AsUser $user.Name $password $kit
    Assert-That ($null -ne $report) '測試帳號的驗收逾時'
    $settled = $report.IsSettled -eq $true
    $lines = @(if ($Handoff) { '### 更新交接與清理驗收' } else { '### 隔離實裝驗收' }) + "- 安裝政策 DisableMSI：$policy"
    if ($Handoff) { $lines += @(Get-HandoffSummary $report $fixtures) }
    else {
        $lines += "- 測試包：同一份原始碼建置的 $OldVersion 與 $NewVersion，不是正式發行檔", '',
        '| 步驟 | 退出碼 | 秒 | 安裝紀錄 | 版本 | 執行檔 SHA-256 | 失敗前已換成新版 |',
        '|---|---|---|---|---|---|---|'
        foreach ($step in $report.Steps) {
            $lines += "| $($step.Name) | $($step.ExitCode) | $($step.Seconds) | $($step.Installed) | $($step.Version) | $($step.ExeSha256) | $($step.ReplacedBeforeFailure) |"
        }
    }
    if ($report.Cleaned) { $lines += "- 中途失敗後解除安裝：$($report.Cleaned)" }
    if ($report.LogEvidence) { $lines += '```', ($report.LogEvidence -join "`n"), '```' }
    Write-Summary $lines
    $profilePath = Get-ProfilePath $user.SID.Value
    Assert-That ([bool]$profilePath) '找不到測試帳號的設定檔'
    $expectedLocal = Join-Path $profilePath 'AppData\Local'
    if ($Handoff) { Assert-HandoffReport $report $fixtures $expectedLocal } else { Assert-Report $report $fixtures $expectedLocal }
}
catch { $problems.Add($_.Exception.Message) }
finally {
    if ($settled) {
        if ($user) { try { Remove-TestUser $user $tag } catch { $problems.Add("清理帳號：$($_.Exception.Message)") } }
        if ($ownsRoot) { try { Remove-OwnedFolder $root $env:RUNNER_TEMP $tag } catch { $problems.Add("清理資料夾：$($_.Exception.Message)") } }
    }
    else { $problems.Add('安裝程式可能還在執行，因此沒有清理；執行機會隨工作結束銷毀') }
}
if ($problems.Count) {
    Write-Summary @("**未通過**：$($problems -join '；')")
    throw '隔離實裝驗收未通過'
}
Write-Summary @('**通過**，帳號與檔案已移除。')
