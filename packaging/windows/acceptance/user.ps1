<#
.SYNOPSIS
以臨時的標準使用者執行實裝驗收。只由 run.ps1 啟動；身分或環境不符時，在任何安裝之前結束。
.DESCRIPTION
結果只寫到標準輸出的一行。Windows Installer 的完整紀錄留在這個帳號的設定檔，隨帳號移除。
#>
[CmdletBinding()]
param()
. (Join-Path $PSScriptRoot 'checks.ps1')

$InstallTimeout = 5 * 60 * 1000
$script:settled = $true
# 確認乾淨起點之後，本次實際嘗試安裝過的產品。只有它們可以在失敗後解除安裝。
$script:attempted = @()
$local = [Environment]::GetFolderPath('LocalApplicationData')
$installFolder = Join-Path $local 'Programs\FolderHelm'
$executable = Join-Path $installFolder 'folderhelm.exe'
$marker = Join-Path $local $MarkerName
$logs = Join-Path $local 'fha-logs'
$data = Join-Path $local 'FolderHelm'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs', 'DoNotVerify')) 'FolderHelm.lnk'
$sentinelFiles = @(
    (Join-Path $data 'update.json')
    (Join-Path ([Environment]::GetFolderPath('UserProfile')) '使用者檔案 哨兵.txt'))

# 只有不存在時回傳空字串；資料夾或讀不到都會拋出錯誤。
function Get-Hash([string]$Path) {
    if (Test-Present $Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() } else { '' }
}
function Test-Write([string]$Folder) {
    $path = Join-Path $Folder ('fha-' + [guid]::NewGuid().ToString('N'))
    try { New-File $path '' } catch [UnauthorizedAccessException] { return $false }
    [IO.File]::Delete($path)
    $true
}
function Test-Read([string]$Folder) {
    try { $null = [IO.Directory]::GetFileSystemEntries($Folder) } catch [UnauthorizedAccessException] { return $false }
    $true
}
function Get-UserContext($Plan) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $sid = $identity.User.Value
    # 第三欄是 SID，與系統語言無關。
    $groups = @(& (Join-Path ([Environment]::SystemDirectory) 'whoami.exe') /groups /fo csv /nh |
            ConvertFrom-Csv -Header Name, Type, Sid, Attributes | ForEach-Object { $_.Sid })
    $registered = Get-ItemProperty -LiteralPath "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$sid"
    [pscustomobject]@{
        Sid = $sid
        ExpectedSid = $Plan.UserSid
        AdministratorSid = $Plan.AdministratorSid
        Name = [Environment]::UserName
        Groups = $groups
        RegisteredProfile = $registered.ProfileImagePath
        LocalAppData = $local
        LocalAppDataVariable = $env:LOCALAPPDATA
        CanWriteLocalAppData = Test-Write $local
        CanWriteKit = Test-Write $PSScriptRoot
        CanReadWork = Test-Read (Split-Path -Parent $PSScriptRoot)
        RunnerVariables = @(Get-ChildItem env: | Where-Object { $_.Name -match '\A(GITHUB|ACTIONS|RUNNER)_' } | ForEach-Object { $_.Name })
    }
}

function Get-MsiValue($Installer, [string]$Name, [object[]]$Arguments) {
    $Installer.GetType().InvokeMember($Name, [Reflection.BindingFlags]::GetProperty, $null, $Installer, $Arguments)
}
# 刻意不用 Win32_Product：查詢它會觸發所有產品的修復檢查。
function Get-Products {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    foreach ($code in @(Get-MsiValue $installer 'RelatedProducts' @($UpgradeCode))) {
        [pscustomobject]@{
            Code = [string]$code
            Version = [string](Get-MsiValue $installer 'ProductInfo' @($code, 'VersionString'))
            IsPerUser = [string](Get-MsiValue $installer 'ProductInfo' @($code, 'AssignmentType')) -ceq '0'
            ExePath = [string](Get-MsiValue $installer 'ComponentPath' @($code, $MainComponent))
        }
    }
}
function Get-Entries([string]$Key) {
    if (-not (Test-Path -LiteralPath $Key)) { return }
    foreach ($item in Get-ChildItem -LiteralPath $Key) {
        if ($item.GetValue('DisplayName') -ceq 'FolderHelm') {
            [pscustomobject]@{ Code = $item.PSChildName; Version = [string]$item.GetValue('DisplayVersion') }
        }
    }
}
function Test-InstallerKey { Test-Path -LiteralPath 'HKCU:\Software\FolderHelm\Installer' }
function Get-State {
    $uninstall = 'Software\Microsoft\Windows\CurrentVersion\Uninstall'
    [pscustomobject]@{
        Products = @(Get-Products)
        Entries = @(Get-Entries "HKCU:\$uninstall")
        MachineEntries = @(Get-Entries "HKLM:\$uninstall").Count + @(Get-Entries 'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall').Count
        HasFolder = Test-Present $installFolder
        Files = @(if (Test-Present $installFolder) { Get-ChildItem -LiteralPath $installFolder -Recurse -Force | ForEach-Object { $_.Name } })
        ExpectedExe = $executable
        ExeSha256 = Get-Hash $executable
        # 捷徑可能存在卻沒有目標，因此分開記錄。
        HasShortcut = Test-Present $shortcut
        ShortcutTarget = if (Test-Present $shortcut) { (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath } else { '' }
        HasInstallerKey = Test-InstallerKey
        HasMarker = Test-Present $marker
        Sentinels = @($sentinelFiles | ForEach-Object { Get-Hash $_ })
    }
}

# 逾時不強制結束安裝程式，只回報；之後不再執行任何安裝或清理。
function Invoke-Installer([string]$Arguments) {
    $log = Join-Path $logs ([guid]::NewGuid().ToString('N') + '.log')
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = Join-Path ([Environment]::SystemDirectory) 'msiexec.exe'
    $start.Arguments = "$Arguments /qn /norestart /l*v `"$log`""
    $start.UseShellExecute = $false
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($start)
    if (-not $process.WaitForExit($InstallTimeout)) {
        $script:settled = $false
        return [pscustomobject]@{ TimedOut = $true; ExitCode = -1; Seconds = [int]$watch.Elapsed.TotalSeconds; Log = '' }
    }
    $script:lastLog = if (Test-Path -LiteralPath $log) { [IO.File]::ReadAllText($log) } else { '' }
    [pscustomobject]@{ TimedOut = $false; ExitCode = $process.ExitCode; Seconds = [int]$watch.Elapsed.TotalSeconds; Log = $script:lastLog }
}
function Install-Fixture([string]$Name, [string]$Property) {
    $path = Join-Path $PSScriptRoot "$Name.msi"
    Assert-That ((Get-Hash $path) -ceq $plan.Fixtures.$Name.Sha256) "測試包 $Name 的內容不符"
    $script:attempted += $plan.Fixtures.$Name.ProductCode
    Invoke-Installer "/i `"$path`" $Property"
}
function Uninstall-Product([string]$Code) { Invoke-Installer "/x $Code" }

$steps = New-Object Collections.Generic.List[object]
$script:lastLog = ''
# 更新交接最後一次執行的經過，只在失敗時回報。
$script:trace = @()
$failure = ''
$cleaned = ''
try {
    $plan = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'plan.json')) | ConvertFrom-Json
    Assert-UserContext (Get-UserContext $plan)
    if ($plan.Handoff -eq $true) {
        . (Join-Path $PSScriptRoot 'handoff.ps1')
        Invoke-Handoff $plan.Fixtures (New-HandoffDriver) $steps
    }
    else {
        Invoke-Acceptance $plan.Fixtures @{
            Prepare = {
                # 已存在就失敗，不沿用也不覆寫。
                $null = New-Item -ItemType Directory -Path $logs
                $null = New-Item -ItemType Directory -Path $data
                foreach ($file in $sentinelFiles) { New-File $file "驗收哨兵 $([guid]::NewGuid())" }
            }
            State = { Get-State }
            Install = { param($Name, $Property) Install-Fixture $Name $Property }
            Uninstall = { param($Code) Uninstall-Product $Code }
            TakeMarker = {
                $hash = Get-Hash $marker
                # 內容不符就留在原處，後續核對會失敗。
                if ($hash -ceq $plan.Fixtures.new.ExeSha256) { [IO.File]::Delete($marker) }
                $hash
            }
            MakeExeLookModified = {
                [IO.File]::SetLastWriteTimeUtc($executable, [DateTime]::UtcNow)
                [IO.File]::GetLastWriteTimeUtc($executable) -gt [IO.File]::GetCreationTimeUtc($executable)
            }
        } $steps
    }
}
catch { $failure = $_.Exception.Message }
finally {
    # 中途失敗時，只解除本次嘗試過、而且位於這個帳號安裝位置的產品。沒有嘗試過就什麼都不做。
    if ($script:attempted.Count -and $script:settled) {
        try {
            foreach ($product in @(Get-Products | Where-Object { $_.IsPerUser -and $_.Code -cin $script:attempted -and $_.ExePath -eq $executable })) {
                # 逾時後不再執行任何安裝程式。
                if (-not $script:settled) { break }
                $cleaned += "$($product.Version)=$((Uninstall-Product $product.Code).ExitCode) "
            }
        }
        catch { $cleaned += "失敗：$($_.Exception.Message)" }
    }
}
$profilePath = [Environment]::GetFolderPath('UserProfile')
$report = [pscustomobject]@{
    Error = $failure.Replace($profilePath, '%USERPROFILE%')
    IsSettled = $script:settled
    LocalAppData = $local
    Steps = $steps.ToArray()
    Cleaned = $cleaned.Trim()
    LogEvidence = @(if ($failure) { Select-LogEvidence $script:lastLog $profilePath ([Environment]::UserName); $script:trace | ForEach-Object { $_.Replace($profilePath, '%USERPROFILE%') } })
}
# 以 Base64 傳回，不受主控台編碼影響。
'FHA-RESULT:' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes((ConvertTo-Json $report -Depth 12 -Compress)))
if ($failure) { exit 1 }
