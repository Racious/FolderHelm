# 只有 GitHub 一次性 Windows 2022 執行機能進入實裝。只讀測試包，不帶正式密鑰。
[CmdletBinding()]
param([switch]$Execute)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$repo=(Resolve-Path "$PSScriptRoot\..\..").Path
$expected=@{
    GITHUB_ACTIONS='true'; GITHUB_SERVER_URL='https://github.com'
    RUNNER_ENVIRONMENT='github-hosted'; RUNNER_OS='Windows'; RUNNER_ARCH='X64'
    ImageOS='win22'; GITHUB_REPOSITORY='Racious/FolderHelm'; GITHUB_EVENT_NAME='workflow_dispatch'
    GITHUB_REF='refs/heads/main'
    GITHUB_WORKFLOW_REF='Racious/FolderHelm/.github/workflows/velopack-acceptance.yml@refs/heads/main'
}
foreach($k in $expected.Keys){
    if([Environment]::GetEnvironmentVariable($k) -cne $expected[$k]){throw "FH_REFUSED $k"}
}
$os=Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$admin=[Security.Principal.WindowsIdentity]::GetCurrent()
if(!$Execute -or $os.CurrentBuildNumber -ne 20348 -or $os.InstallationType -notlike 'Server*' -or
    !(New-Object Security.Principal.WindowsPrincipal $admin).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or
    $repo -ne $env:GITHUB_WORKSPACE -or $env:GITHUB_SHA -cnotmatch '^[a-f0-9]{40}$' -or
    (git -C $repo rev-parse HEAD) -cne $env:GITHUB_SHA){throw 'FH_REFUSED platform'}
$changes=git --no-optional-locks -C $repo status --porcelain
if($LASTEXITCODE -or $changes){throw 'FH_REFUSED source'}
$kit='C:\FolderHelmTest'
if(Test-Path -LiteralPath $kit){throw 'Kit already exists'}
$source=Join-Path $repo 'target\vp-acceptance'
$tag=[guid]::NewGuid().ToString('N')
$name='fha-'+$tag.Substring(0,8)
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
$pass=New-RandomPassword
$null=New-Item -ItemType Directory -Path $kit
Protect-Folder $kit
Copy-Item -LiteralPath "$source\0.1.0\FolderHelm.VelopackV1-win-Setup.exe" -Destination "$kit\setup.exe"
Copy-Item -LiteralPath "$source\0.1.1" -Recurse -Destination "$kit\feed"
Copy-Item -LiteralPath "$source\public-key","$PSScriptRoot\vp-user.ps1" -Destination $kit
[IO.File]::WriteAllText("$kit\account",$name)
foreach($v in '0.1.0','0.1.1'){
    [IO.File]::WriteAllText("$kit\$v.hash",(Get-FileHash "$source\app-$v\folderhelm.exe").Hash)
}
$user=New-LocalUser -Name $name -Password $pass -Description $tag -AccountExpires (Get-Date).AddHours(2)
try{
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $user.SID.Value
    [IO.File]::WriteAllText("$kit\sid",$user.SID.Value)
    $acl=Get-Acl $kit
    $acl.AddAccessRule((New-FolderRule $user.SID.Value 'ReadAndExecute'))
    Set-Acl $kit $acl
    $start=New-Object Diagnostics.ProcessStartInfo
    $start.FileName=Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $start.Arguments="-NoProfile -NonInteractive -ExecutionPolicy Bypass -File $kit\vp-user.ps1"
    $start.WorkingDirectory=$kit
    $start.UseShellExecute=$false
    $start.CreateNoWindow=$true
    $start.LoadUserProfile=$true
    $start.Domain=[Environment]::MachineName
    $start.UserName=$name
    $start.Password=$pass
    $start.RedirectStandardOutput=$start.RedirectStandardError=$true
    $proc=[Diagnostics.Process]::Start($start)
    $o=$proc.StandardOutput.ReadToEndAsync()
    $e=$proc.StandardError.ReadToEndAsync()
    if(!$proc.WaitForExit(900000) -or !$o.Wait(15000) -or !$e.Wait(15000)){throw 'isolated user timed out'}
    foreach($line in ($o.Result+"`n"+$e.Result) -split '\r?\n'){Write-Host "FH | $line"}
    if($proc.ExitCode -or $o.Result -notmatch '(?m)^FH_ACCEPTED\r?$'){throw 'acceptance failed'}
}finally{
    $pass.Dispose()
    # 執行機為一次性。只移除本次建立的帳號，資料交由執行機銷毀，不跨權限遞迴刪除。
    if((Get-LocalUser -SID $user.SID).Description -ceq $tag){Remove-LocalUser -SID $user.SID}
}
