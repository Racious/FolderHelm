# 同一套打包器供正式發行與隔離測試使用。只建立成品，不安裝。
[CmdletBinding()]
param([switch]$Acceptance)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$repo=(Resolve-Path "$PSScriptRoot\..\..").Path
Set-Location -LiteralPath $repo
$platform='x86_64-pc-windows-msvc'
$mode=if($Acceptance){'acceptance'}else{'release'}
$id=if($Acceptance){'FolderHelm.VelopackV1'}else{'FolderHelm'}
# 版號取自目前的 manifest。兩檔都必須恰好有一筆自身套件，而且版號相同；在建立任何檔案之前核對。
$marker='(?m)^name = "folderhelm"\nversion = "(\d+\.\d+\.\d+)"$'
$manifests=[ordered]@{}
$current=$null
foreach($file in 'Cargo.toml','Cargo.lock'){
    $text=[IO.File]::ReadAllText("$repo\$file").Replace("`r`n","`n")
    $found=[regex]::Matches($text,$marker)
    if($found.Count -ne 1){throw "version marker $file"}
    $value=$found[0].Groups[1].Value
    if($current -and $value -cne $current){throw "version mismatch: Cargo.toml $current, $file $value"}
    $current=$value
    $manifests[$file]=$text
}
$icon="$repo\assets\icon\FolderHelm.ico"
foreach($file in "$repo\build.rs","$repo\assets\icon\FolderHelm.rc",$icon){
    if(!(Test-Path -LiteralPath $file -PathType Leaf)){throw "missing build resource $file"}
}
$root=Join-Path $repo "target\vp-$mode"
if (Test-Path -LiteralPath $root) {throw "請使用全新的建置目錄，已存在 $root"}
$null=New-Item -ItemType Directory -Path $root
$env:TMP=$env:TEMP=(New-Item -ItemType Directory -Path "$root\tmp").FullName
$env:DOTNET_CLI_HOME=$root
$env:DOTNET_CLI_TELEMETRY_OPTOUT='1'
$env:CARGO_TARGET_DIR=Join-Path $repo 'target'
$archive="$root\vpk.nupkg"
[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12
$pin='AC9BE73846D9A7A76483F8684ABD1503CD50703B992727429DCDC045589C5E08'
$cached="$repo\target\velopack-v2a\tools\vpk.1.2.161.nupkg"
if(Test-Path -LiteralPath $cached){Copy-Item -LiteralPath $cached -Destination $archive}
else{(New-Object Net.WebClient).DownloadFile('https://api.nuget.org/v3-flatcontainer/vpk/1.2.161/vpk.1.2.161.nupkg',$archive)}
if((Get-FileHash -LiteralPath $archive).Hash -cne $pin){throw 'vpk package mismatch'}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::ExtractToDirectory($archive,"$root\tools")
$tool="$root\tools\tools\net8.0\any\vpk.dll"
$utf8=New-Object Text.UTF8Encoding $false
$versions=@($current)
if($Acceptance){$versions=@('0.1.0','0.1.1')}
foreach($v in $versions){
    $source=$repo
    $flags=@()
    if($Acceptance){
        $source=(New-Item -ItemType Directory -Path "$root\source-$v").FullName
        Copy-Item -LiteralPath "$repo\src","$repo\tests","$repo\assets" -Recurse -Destination $source
        Copy-Item -LiteralPath "$repo\build.rs","$repo\LICENSE","$repo\THIRD-PARTY-NOTICES.md" -Destination $source
        foreach($file in 'Cargo.toml','Cargo.lock'){
            [IO.File]::WriteAllText("$source\$file",($manifests[$file] -replace $marker,("name = `"folderhelm`"`nversion = `"$v`"")),$utf8)
        }
        $flags=@('--features','acceptance')
    }
    cargo build --release --locked --bin folderhelm --target $platform --config "target.$platform.rustflags=['-C','target-feature=+crt-static']" --manifest-path "$source\Cargo.toml" @flags
    if($LASTEXITCODE){throw "build $v"}
    $app=(New-Item -ItemType Directory -Path "$root\app-$v").FullName
    Copy-Item -LiteralPath "$env:CARGO_TARGET_DIR\$platform\release\folderhelm.exe" -Destination $app
    & "$PSScriptRoot\check-runtime.ps1" -Path "$app\folderhelm.exe"
    $exe=[IO.File]::ReadAllBytes("$app\folderhelm.exe")
    $found=[regex]::Matches([Text.Encoding]::ASCII.GetString($exe),'FH-PACK:([a-zA-Z0-9.]+):([0-9.]+);')
    if(!$found.Count -or @($found|Where-Object {$_.Groups[1].Value -cne $id -or $_.Groups[2].Value -cne $v}).Count){throw "binary identity $v"}
    $notes="$repo\packaging\windows\notes.md"
    if($Acceptance){
        $notes="$root\notes-$v.md"
        [IO.File]::WriteAllText($notes,"預覽測試 $v",$utf8)
    }
    $out="$root\$v"
    dotnet $tool pack --legacyConsole --skip-updates --packId $id --packVersion $v --packDir $app --mainExe folderhelm.exe --icon $icon --channel win --runtime win-x64 --outputDir $out --releaseNotes $notes --packTitle FolderHelm --packAuthors FolderHelm --delta None --noPortable
    if($LASTEXITCODE){throw "vpk $v"}
    $pkg="$out\$id-$v-full.nupkg"
    $setup="$out\$id-win-Setup.exe"
    $feed=Get-Content -Raw -Encoding UTF8 "$out\releases.win.json"|ConvertFrom-Json
    $a=$feed.Assets[0]
    if($feed.Assets.Count -ne 1 -or $a.PackageId -cne $id -or $a.Version -cne $v -or $a.Type -cne 'Full' -or $a.FileName -cne "$id-$v-full.nupkg" -or $a.Size -ne (Get-Item $pkg).Length -or $a.SHA256 -ne (Get-FileHash $pkg).Hash -or !$a.NotesMarkdown){throw 'feed mismatch'}
    $z=[IO.Compression.ZipFile]::OpenRead($pkg)
    try{
        $expected=@('[Content_Types].xml','_rels/.rels',"$id.nuspec",'setup.ico','lib/app/FolderHelm_ExecutionStub.exe','lib/app/Squirrel.exe','lib/app/folderhelm.exe','lib/app/sq.version')
        if(Compare-Object -ReferenceObject $expected -DifferenceObject @($z.Entries.FullName) -CaseSensitive){throw "entries: $($z.Entries.FullName)"}
        foreach($pair in @('lib/app/folderhelm.exe',"$app\folderhelm.exe"),@('setup.ico',$icon)){
            $payload=$z.GetEntry($pair[0]).Open()
            try{if((Get-FileHash -InputStream $payload).Hash -ne (Get-FileHash -LiteralPath $pair[1]).Hash){throw "payload mismatch $($pair[0])"}}finally{$payload.Dispose()}
        }
        foreach($entry in "$id.nuspec",'lib/app/sq.version'){
            $reader=New-Object IO.StreamReader ($z.GetEntry($entry).Open())
            try{$meta=([xml]$reader.ReadToEnd()).package.metadata}finally{$reader.Dispose()}
            if($meta.id -cne $id -or $meta.version -cne $v -or $meta.channel -cne 'win' -or $meta.mainExe -cne 'folderhelm.exe' -or $meta.machineArchitecture -ne 'x64'){throw "metadata $entry"}
        }
    }finally{$z.Dispose()}
    $stream=[IO.File]::OpenRead($setup)
    try{
        $stream.Position=$stream.Length-$a.Size
        if((Get-FileHash -InputStream $stream).Hash -ne $a.SHA256){throw 'installer mismatch'}
    }finally{$stream.Dispose()}
    Write-Host "$id $v $($a.SHA256)"
}
if($Acceptance){
    node experiments/velopack/packaging/sign-test.mjs "$root\public-key" "$root\0.1.1\releases.win.json"
    if($LASTEXITCODE){throw 'fixture signature'}
}
