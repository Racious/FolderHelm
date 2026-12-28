# 僅接受本次 runner 建立、無權改寫測試套件的標準使用者。
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
$groups=@(& "$env:SystemRoot\System32\whoami.exe" /groups /fo csv /nh |ConvertFrom-Csv -Header Name,Type,Sid,Attributes |ForEach-Object {$_.Sid})
$name=$identity.Name.Split('\')[-1]
$kit='C:\FolderHelmTest'
if($PSScriptRoot -ne $kit -or $name -cnotmatch '^fha-[0-9a-f]{8}$' -or
   $groups -contains 'S-1-5-32-544' -or $groups -notcontains 'S-1-16-8192' -or
   $identity.User.Value -cne [IO.File]::ReadAllText("$kit\sid") -or
   $name -cne [IO.File]::ReadAllText("$kit\account") -or
   (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').InstallationType -notlike 'Server*'){throw 'FH_REFUSED user'}
$base=[Environment]::GetFolderPath('LocalApplicationData')
if(!$base -or $base -ne "C:\Users\$name\AppData\Local"){throw 'profile'}
$env:USERNAME=$name
$env:USERPROFILE="C:\Users\$name"
$env:LOCALAPPDATA=$base
$env:APPDATA="$env:USERPROFILE\AppData\Roaming"
$env:TEMP=$env:TMP="$base\Temp"
$root="$base\FolderHelm.VelopackV1"
$exe="$root\current\folderhelm.exe"
$helper="$root\Update.exe"
$arp='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FolderHelm.VelopackV1'
if((Test-Path -LiteralPath $root) -or (Test-Path -LiteralPath $arp)){throw 'nonempty profile'}
function Invoke-TestStep([string]$File,[string[]]$Arguments){
    $p=Start-Process -FilePath $File -ArgumentList $Arguments -PassThru -WindowStyle Hidden
    if(!$p.WaitForExit(120000)){throw "timeout $File $Arguments"}
    if($p.ExitCode){throw "$File $Arguments returned $($p.ExitCode)"}
    $p.Id
}
function Assert-Version([string]$Version){
    [xml]$xml=Get-Content -LiteralPath "$root\current\sq.version" -Raw -Encoding UTF8
    $m=$xml.package.metadata
    if($m.version -cne $Version -or $m.id -cne 'FolderHelm.VelopackV1' -or
        $m.channel -cne 'win' -or (Get-FileHash $exe).Hash -cne [IO.File]::ReadAllText("$kit\$Version.hash")){
        throw "wrong version: $Version"
    }
}
function Get-Snapshot([string]$Phase){
    $map=@{}
    foreach($file in Get-ChildItem -LiteralPath $root -Recurse -Force -File){
        $relative=$file.FullName.Substring($root.Length+1)
        $map[$relative]=$file.Length
        if($relative -match 'packages\\|Update\.exe$|Squirrel\.exe$'){Write-Host "$Phase $relative $($file.Length)"}
    }
    $map
}
function Assert-Probe([string]$Version){
    Assert-Version $Version
    $appId=Invoke-TestStep $exe @('--fh-probe')
    if([IO.File]::ReadAllText("$base\fh-probe-$Version").Trim() -cne "$Version $appId"){throw 'probe'}
}
$sentinel="$base\keep-me.txt"
[IO.File]::WriteAllText($sentinel,$name)
$null=Invoke-TestStep "$kit\setup.exe" @('--silent')
Assert-Probe '0.1.0'
$null=Invoke-TestStep ($exe.ToLowerInvariant()) @('--fh-interrupted')
$recoveryId=Invoke-TestStep $exe @('--fh-recover')
if([IO.File]::ReadAllText("$base\fh-recovered").Trim() -cne "0.1.0 $recoveryId"){throw 'recovery result'}
Assert-Version '0.1.0'
Write-Host 'Interrupted handoff reported once; old version still usable'
$before=Get-Snapshot 'installed'
$oldPid=Invoke-TestStep $exe @('--fh-upgrade')
$limit=[DateTime]::UtcNow.AddMinutes(2)
do{
    Start-Sleep -Milliseconds 500
    if([DateTime]::UtcNow -gt $limit){throw 'restart timeout'}
}until(Test-Path -LiteralPath "$base\fh-restart")
$marker=[IO.File]::ReadAllText("$base\fh-restart").Trim()
if($marker -notmatch '^0\.1\.1 (\d+)$' -or [int]$Matches[1] -eq $oldPid){throw 'restart evidence'}
$restarted=Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue
if($restarted -and !$restarted.WaitForExit(15000)){throw 'restarted process hung'}
Assert-Version '0.1.1'
$after=Get-Snapshot 'restarted'
Assert-Probe '0.1.1'
$final=Get-Snapshot 'reopened'
$deleted=0L
foreach($key in $before.Keys){if(!$final.ContainsKey($key)){$deleted+=$before[$key]; Write-Host "removed $key $($before[$key])"}}
$net=($before.Values|Measure-Object -Sum).Sum-($final.Values|Measure-Object -Sum).Sum
Write-Host "Removed file bytes $deleted, net logical bytes saved $net. The current full package may remain for repair."
if(!@($before.Keys -match '0\.1\.0-full\.nupkg$').Count -or @($final.Keys -match '0\.1\.0-full\.nupkg$|\.partial$').Count){throw 'old package cleanup'}
if([IO.File]::ReadAllText($sentinel) -cne $name){throw 'sentinel'}
$null=Invoke-TestStep $helper @('uninstall','--silent')
Start-Sleep -Seconds 5
if((Test-Path $exe) -or (Test-Path $arp) -or (Test-Path $helper) -or [IO.File]::ReadAllText($sentinel) -cne $name){throw 'uninstall residue'}
if(Test-Path $root){$left=Get-Snapshot 'residual';if($left.Count){throw 'remaining files'}}
Write-Output 'FH_ACCEPTED'
