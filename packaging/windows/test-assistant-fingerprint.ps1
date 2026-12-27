<#
.SYNOPSIS
以無害的檔案測試候選指紋。所有檔案都在 target\tmp 下自建的資料夾，結束時移除；不安裝任何套件。
#>
[CmdletBinding()]
param()
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')
$fingerprint = Join-Path $PSScriptRoot 'assistant-fingerprint.ps1'
$repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).ProviderPath

$script:passed = 0
function Test-Case([string]$Name, [scriptblock]$Body) {
    & $Body
    $script:passed++
    "通過：$Name"
}
function Assert([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
# 必須失敗，而且沒有輸出任何指紋。
function Assert-Refused([string]$Pattern, [string]$Path, [string]$Version, [string]$Payload) {
    $output = New-Object Collections.Generic.List[object]
    try { & $fingerprint -Path $Path -Version $Version -Payload $Payload | ForEach-Object { $output.Add($_) } } catch {
        Assert ($_.Exception.Message -match $Pattern) "錯誤訊息不符「$Pattern」：$($_.Exception.Message)"
        Assert ($output.Count -eq 0) '失敗前已輸出指紋'
        return
    }
    throw "應該失敗卻成功：$Pattern"
}
function Get-Listing([string]$Folder) {
    (Get-ChildItem -LiteralPath $Folder -Recurse -File | Sort-Object FullName | ForEach-Object {
            "$($_.FullName)|$($_.Length)|$((Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash)" }) -join "`n"
}

$root = New-WorkFolder (New-Item -ItemType Directory -Force -Path (Join-Path $repository 'target\tmp')).FullName
$folder = (New-Item -ItemType Directory -Path (Join-Path $root '含 空白 與中文')).FullName
try {
    $program = Join-Path $folder '主程式.bin'
    $rebuilt = Join-Path $folder '重建品.bin'
    [IO.File]::WriteAllText($program, 'FolderHelm fingerprint test' + ('x' * 100000), [Text.Encoding]::ASCII)
    # 長度相同，只差一個位元組。
    [IO.File]::WriteAllText($rebuilt, 'FolderHelm fingerprint tesT' + ('x' * 100000), [Text.Encoding]::ASCII)
    $package = Join-Path $folder '測試.msi'
    $null = New-FolderHelmPackage -Payload $program -Version '0.1.1' -Destination $package

    Test-Case '指紋等於通過檢查的執行檔，且不寫入任何檔案' {
        $before = Get-Listing $root
        $result = @(& $fingerprint -Path $package -Version '0.1.1' -Payload $program)
        Assert ($result.Count -eq 1) "輸出了 $($result.Count) 個物件"
        $result = $result[0]
        Assert ($result.Product -ceq 'FolderHelm' -and $result.Target -ceq 'windows-x86_64') '產品或平台不符'
        Assert ($result.Version -ceq '0.1.1') '版本不符'
        Assert ($result.Size -eq 100027) "長度不符：$($result.Size)"
        Assert ($result.SHA256 -ceq (Get-FileHash -LiteralPath $program -Algorithm SHA256).Hash.ToLowerInvariant()) '執行檔的 SHA-256 不符'
        Assert ($result.PackageSize -eq (Get-Item -LiteralPath $package).Length) '套件長度不符'
        Assert ($result.PackageSHA256 -ceq (Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash.ToLowerInvariant()) '套件的 SHA-256 不符'
        Assert ($result.SHA256 -cne $result.PackageSHA256) '誤用了 MSI 本身的雜湊'
        Assert ((Get-Listing $root) -ceq $before) '檔案有變動'
    }
    Test-Case '拒絕重建品、錯誤版本、以 MSI 代替執行檔與不是 MSI 的檔案' {
        Assert-Refused '未通過' $package '0.1.1' $rebuilt
        Assert-Refused '未通過' $package '0.1.2' $program
        Assert-Refused '有效的三段數字' $package 'v0.1.1' $program
        Assert-Refused '未通過' $package '0.1.1' $package
        Assert-Refused '辨識安裝套件' $program '0.1.1' $program
    }
    Test-Case '拒絕被改過的套件' {
        $changed = Join-Path $folder 'changed.msi'
        Copy-Item -LiteralPath $package -Destination $changed
        $database = [FolderHelm.Packaging.MsiDatabase]::OpenForEdit($changed)
        try {
            $database.Execute("INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('ALLUSERS', '1')")
            $database.Commit()
        }
        finally { $database.Dispose() }
        Assert-Refused '未通過' $changed '0.1.1' $program
    }
    Test-Case '有人能改寫執行檔或 MSI 時拒絕' {
        foreach ($path in $program, $package) {
            $writer = [IO.File]::Open($path, 'Open', 'ReadWrite', 'ReadWrite')
            try { Assert-Refused '使用|used by another process' $package '0.1.1' $program } finally { $writer.Dispose() }
        }
    }
    Test-Case '檢查期間不能改寫、改名或刪除，結束後放開' {
        # 換上會在檢查途中嘗試更動檔案的替身，其餘照常執行。
        $scripts = (New-Item -ItemType Directory -Path (Join-Path $root 'scripts')).FullName
        Copy-Item -LiteralPath $fingerprint -Destination $scripts
        $attempts = @'
param($Path, $Version, $Payload)
foreach ($file in $Path, $Payload) {
    foreach ($change in { [IO.File]::Open($file, 'Open', 'Write', 'ReadWrite').Dispose() }, { [IO.File]::Move($file, "$file.moved") }, { [IO.File]::Delete($file) }) {
        $blocked = $false
        try { & $change } catch { $blocked = $true }
        if (-not $blocked) { throw "檢查期間可以更動：$change" }
    }
}
& 'VERIFY' -Path $Path -Version $Version -Payload $Payload
'@
        $attempts = $attempts.Replace('VERIFY', (Join-Path $PSScriptRoot 'verify.ps1').Replace("'", "''"))
        [IO.File]::WriteAllText((Join-Path $scripts 'verify.ps1'), $attempts, (New-Object Text.UTF8Encoding $true))
        $result = & (Join-Path $scripts 'assistant-fingerprint.ps1') -Path $package -Version '0.1.1' -Payload $program
        Assert ($result.Size -eq 100027) '沒有取得指紋'

        # 檢查的結果與鎖住的檔案不同時，不輸出指紋。
        $lying = "param(`$Path, `$Version, `$Payload)`n[pscustomobject]@{ Size = 1; SHA256 = 'a'; PayloadSHA256 = 'b' }"
        [IO.File]::WriteAllText((Join-Path $scripts 'verify.ps1'), $lying, (New-Object Text.UTF8Encoding $true))
        $original = $fingerprint
        try {
            $script:fingerprint = Join-Path $scripts 'assistant-fingerprint.ps1'
            Assert-Refused '結果不同' $package '0.1.1' $program
        }
        finally { $script:fingerprint = $original }
        foreach ($path in $program, $package) { [IO.File]::Open($path, 'Open', 'ReadWrite', 'None').Dispose() }
    }
}
finally { Remove-Item -LiteralPath $root -Recurse -Force }
"全部通過：$($script:passed) 項"
