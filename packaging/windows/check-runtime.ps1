# 檢查實際匯入表。即使 RUSTFLAGS 蓋掉打包設定也不能產出依賴動態 CRT 的安裝包。
param([Parameter(Mandatory)][string]$Path)
$ErrorActionPreference='Stop'
$locator=Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$dump=& $locator -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -Last 1
if($LASTEXITCODE -or !$dump){throw 'Cannot locate dumpbin'}
$imports=& $dump /NOLOGO /DEPENDENTS (Get-Item -LiteralPath $Path).FullName
if($LASTEXITCODE -or !($imports -match '^\s*kernel32\.dll\s*$')){throw "Cannot read PE imports: $Path"}
$dynamic=$imports -match '^\s*(?:(?:vcruntime|msvcp|concrt|vcomp)\d+\w*|ucrtbased?|api-ms-win-crt-[\w-]+)\.dll\s*$'
if($dynamic){throw "Dynamic CRT import in $Path - $($dynamic -join ', ')"}
Write-Host "Static CRT check passed: $Path"
