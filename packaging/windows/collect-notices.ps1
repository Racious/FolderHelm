<#
.SYNOPSIS
依鎖定的 Windows x64 正式版相依，重新產生或核對 THIRD-PARTY-NOTICES.md。
.DESCRIPTION
全文取自各套件附隨的檔案、原始檔中的著作權註解、Rust 工具鏈附的聲明，以及釘選內容雜湊的上游授權檔。
遇到沒看過的授權、找不到全文或雜湊不符就停止，不自行推測，也不判斷是否合規。

一般執行會寫入 THIRD-PARTY-NOTICES.md，只在缺少上游授權檔時連線。
-Check 完全離線，不寫檔；內容與重新產生的不同就失敗。
#>
[CmdletBinding()]
param([switch]$Check)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FolderHelm.Msi.psm1')
$repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).ProviderPath
$document = Join-Path $repository 'THIRD-PARTY-NOTICES.md'
$platform = 'x86_64-pc-windows-msvc'
$toolchain = '1.95.0'
$utf8 = New-Object Text.UTF8Encoding $false, $true
$fence = '~~~~~~~~~~~~'

# 可選擇的授權採用哪一種；AND 的每一項都列出。沒列在這裡的寫法會停止，必須由人決定。
$elections = @{
    'ISC' = 'ISC'; 'CDLA-Permissive-2.0' = 'CDLA-Permissive-2.0'
    'Apache-2.0 OR ISC OR MIT' = 'MIT'
    'Apache-2.0 AND ISC' = 'Apache-2.0','ISC'
    'ISC AND (Apache-2.0 OR ISC)' = 'ISC'
    'ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)' = 'ISC','Apache-2.0','MIT','BSD-3-Clause'
    'MIT' = 'MIT'; 'Apache-2.0' = 'Apache-2.0'; 'BSD-3-Clause' = 'BSD-3-Clause'; 'BSD-2-Clause' = 'BSD-2-Clause'
    'Unicode-3.0' = 'Unicode-3.0'; 'Zlib' = 'Zlib'; 'bzip2-1.0.6' = 'bzip2-1.0.6'
    'MIT OR Apache-2.0' = 'MIT'; 'Apache-2.0 OR MIT' = 'MIT'; 'Unlicense OR MIT' = 'MIT'
    'MIT OR Apache-2.0 OR Zlib' = 'MIT'; 'Zlib OR Apache-2.0 OR MIT' = 'MIT'; 'MIT OR Zlib OR Apache-2.0' = 'MIT'
    '0BSD OR MIT OR Apache-2.0' = 'MIT'; 'BSD-2-Clause OR Apache-2.0 OR MIT' = 'MIT'
    'BSD-3-Clause OR Apache-2.0' = 'BSD-3-Clause'; 'Apache-2.0 OR BSL-1.0' = 'Apache-2.0'
    'CC0-1.0 OR MIT-0 OR Apache-2.0' = 'CC0-1.0'
    '(MIT OR Apache-2.0) AND Unicode-3.0' = 'MIT', 'Unicode-3.0'
}
# 用來確認採用的授權真的有全文，而不只是檔名。
$evidence = @{
    'ISC' = 'Permission to use, copy, modify, and(/or)? distribute'
    'CDLA-Permissive-2.0' = 'Community Data License Agreement - Permissive - Version 2.0'
    'MIT' = 'Permission\s+is\s+hereby\s+granted,\s+free\s+of\s+charge'
    'Apache-2.0' = 'TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION'
    'BSD-3-Clause' = 'Neither the name|may not be used to endorse|may be used to endorse'
    'BSD-2-Clause' = 'Redistributions in binary form must reproduce'
    'Unicode-3.0' = 'UNICODE LICENSE V3'
    'Zlib' = 'This software is provided .as-is., without any express or implied'
    'bzip2-1.0.6' = 'Julian R Seward'
    'CC0-1.0' = 'CC0 1.0 Universal'
}
# 檔名指明某一種授權時，只在採用它時附上；其他名稱（LICENSE、COPYRIGHT、NOTICE 等）一律附上。
$named = [ordered]@{
    'APACHE' = 'Apache-2.0'; '0BSD' = '0BSD'; 'BSD-3' = 'BSD-3-Clause'; 'BSD' = 'BSD-2-Clause'; 'BOOST' = 'BSL-1.0'
    'ZLIB' = 'Zlib'; 'UNLICENSE' = 'Unlicense'; 'MIT' = 'MIT'
}
$github = 'https://raw.githubusercontent.com'
$accesskit = "$github/AccessKit/accesskit/a55d3e1a18bb9ef0e4bccc9083fb13c3e0ad8969"
# 套件沒有附授權檔時，取自套件自己記載的上游 commit。雜湊以整理過換行與行尾空白的內容計算。
$upstream = @{
    'velopack' = @(, @("$github/velopack/velopack/92d6a1c91716729d449034df5c50307dcce39493/LICENSE", '5afe4ed80f71cda491d55916ae96a92423c7e65b58fe43db65db20218d163e66'))
    'accesskit' = @(@("$accesskit/LICENSE-MIT", '30fefc3a7d6a0041541858293bcbea2dde4caa4c0a5802f996a7f7e8c0085652'), @("$accesskit/AUTHORS", 'be69a20b1927f281a054e58f923eae008b9088ffc9bcdd31a29f00f27730b8fd'), @("$accesskit/LICENSE.chromium", '3dbd2c90050b652d63656481c3e5871c52261575292db77d4ea63419f187a55b'))
    'lyon' = @(, @("$github/nical/lyon/db98d26a1a90076a7a894262dcb51117eef643c8/LICENSE-MIT", 'af6e2a74133b16af9b4e72c48ddb2d88269038d438f26b7207b3f2f6e240ec6a'))
    'profiling' = @(, @("$github/aclysma/profiling/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-MIT", 'c8167fdeeed46d3f244d3f85c5bf998ce889343691c32be2c61a8bc4b5c08333'))
    # 0.4.1 沒有新版；授權全文是上游在發布之後的下一個 commit 補上的。
    'seahash' = @(, @('https://gitlab.redox-os.org/redox-os/seahash/-/raw/3088c5c912b70b586d27bf553fbe964e025a2c89/LICENSE', '30fefc3a7d6a0041541858293bcbea2dde4caa4c0a5802f996a7f7e8c0085652'))
    'svg_fmt' = @(, @("$github/nical/rust_debug/93f414cd572b5c2781df93dbdc068ed13443d05a/LICENSE", '17b3cce947204ef9d9e036251420444a144d86a12aaf2929c14535904c9a32f2'))
    'taffy' = @(, @("$github/DioxusLabs/taffy/45a56299d366ddb383e593a1f0372158d00e8530/LICENSE", 'e10a3d53c30f6ec4176c75154faf715a479f892e3885b54e92ff79c5059f01d2'))
}

# 套件原始碼註明改寫自其他專案，但沒有附上對方的授權全文，因此另外補上。
# 授權檔沒有寫出著作權人時，第五欄是原始檔檔首的聲明。
# 沒列的借用是依當時的版本、平台與功能判斷，下面任何一項改變都要重新檢視：
# - 沒有編譯：serde_json 的 src/lexical（rust-lexical，需要 float_roundtrip）、chrono 的 tz_info（tz-rs，只用於 Unix）。
# - 公有領域、沒有附帶條件：fastrand 的 wyhash 常數、rand 的 xoshiro256++、heapless 的 spsc。
# - 來源已在本檔列出，或只是參考概念、規格與公式。
# - 授權無法確認的片段列在「散布範圍與來源註記」。
# 雜湊涵蓋所有套件的版本、git commit 與啟用的功能；不符時重新檢視套件註明的借用來源，再更新這個值。
$reviewed = '484d7e8835c9fe7a3b4f16a6b94af01dd16716bc1e23b122b44b46317c10d9a8'
$derived = @(
    @('gpui、gpui_windows', '文字的 gamma 修正，改寫自 Microsoft Terminal（MIT）', "$github/microsoft/terminal/1283c0f5b99a2961673249fa77c6b986efb5086c/LICENSE", 'e3c3baf81bbb384bb0f46a0091df03d0cd5face8b6033217235d7483ae90a5d4'),
    @('http_client', '`AsyncBody` 參考 Isahc（MIT）', "$github/sagebind/isahc/5c533f1ef4d6bdf1fd291b5103c22110f41d0bf0/LICENSE", 'b132c8402835bbc8958da6260812578f534c9b87913884f1de024e5e7c2a8389'),
    @('lyon_geom', '貝茲曲線交點，移植自 Paper.js（MIT）', "$github/paperjs/paper.js/0deddebb2c83ea2a0c848f7c8ba5e22fa7562a4e/LICENSE.txt", 'b00124500a365655c47a119994abce5958b4efa97975356d8eac4846c273aad7'),
    @('kurbo', '曲線近似與力矩計算，移植自 fontTools（MIT）', "$github/fonttools/fonttools/3b9a73ff8379ab49d3ce35aaaaf04b3a7d9d1655/LICENSE", 'bcf9c4f3815a8ef8945325d6900169c034994e6f4a3c4ff11455cbcee43ff23f'),
    @('exr', '部分壓縮與量化，移植自 OpenEXR（BSD-3-Clause）', "$github/AcademySoftwareFoundation/openexr/v3.4.0/LICENSE.md", '375170e21e4f7b2a6424f283abc6aa75927aed99c23762d67e936cd16c2ebc32'),
    @('resvg', '方框模糊，改寫自 fastblur（MIT）', "$github/fschutt/fastblur/80063b2ef9f16ed04259ceb661f5626970e18abf/LICENSE-MIT", '1847e0e0698142ed4347c1441a9fa81c8fbddd44b1d8bbcd5e3647f991759d7f'),
    @('image-webp', '透明混合與 YUV 轉換，改寫自 libwebp（BSD-3-Clause）', "$github/webmproject/libwebp/8534f53960befac04c9631e6e50d21dcb42dfeaf/COPYING", '5fc4a917a185fc4ff0411ee2b8febb48031f83286beade2a1e3602df71e784a3'),
    @('zmij', '逐行移植自 Victor Zverovich 的 C++ 版 zmij（MIT）', "$github/vitaut/zmij/b32688a1849d1b8f092c1740c61a6b05ea4679ae/LICENSE", '8845babc0fd92fd65a33038785171f4f287ff37c27e7ae63602b82657a1bf7ce'),
    @('spin', '讀寫鎖改寫自 folly 的 `RWSpinLock.h`（Apache-2.0）', "$github/facebook/folly/a0394d84f2d5c3e50ebfd0566f9d3acb52cfab5a/LICENSE", '337593486b24bfe20aa8a76d1a15558b7202dea693e2945d7c5afdc974198e5d', 'Copyright 2011-present Facebook, Inc.'),
    @('parking_lot', '讀寫鎖改寫自 Boost.Thread 的 `upgrade_mutex`（BSL-1.0）', "$github/boostorg/boost/dc34d8c04d6fb852ee9aa0165e345039cc11cf38/LICENSE_1_0.txt", '8d8291caf1cee26d23acf3eb67c9f9a2d58f1c681b16a4fbe8cbfb9e3c0b5a9b', 'Copyright Howard Hinnant 2007-2010. Copyright Vicente J. Botet Escriba 2012.'),
    @('zune-inflate', '壓縮與解壓縮以 libdeflate 為基礎（MIT）', "$github/ebiggers/libdeflate/01c8a30f8263d01ba628f8a095a4e18b7895d5b9/COPYING", 'c81b2028400395234f4a2864670b4f3836c46f806bd3dba9f0ef36d7084139e5'),
    @('hashbrown', '雜湊表移植自 Abseil 的 SwissTable（Apache-2.0）', "$github/abseil/abseil-cpp/c8713eceb8a95713b52c067c735ef4dd8cdba460/LICENSE", 'a48a5e0eb7baa16390fb777b366c294f9840e74d2e6795502288f27cd5135834', 'Copyright 2018 The Abseil Authors.'),
    @('rustybuzz、ttf-parser', '文字排版與字型表格，移植自 HarfBuzz（Old MIT）', "$github/harfbuzz/harfbuzz/c7ef6a2ed58ae8ec108ee0962bef46f42c73a60c/COPYING", '52bbb9bf44598471a23ceb9de91f3b89dc488be649d215cc29a2c92d67639774'),
    @('tiny-skia', '`src/wide` 的向量型別，改寫自 wide（Zlib）', "$github/Lokathor/wide/bbef5560c9e5d90b12917d2ba21358d8fc7a2f3f/LICENSE-ZLIB.txt", '82046e0db7f7e07ccc8b7739d5876ad9a4e9d8f0724711f5b969c2a47c6f40cd'),
    @('fixedbitset', '`src/range.rs` 取自 odds（MIT）', "$github/bluss/odds/f331c3282d5c4d446f29d35cf9708c1c2fb828e4/LICENSE-MIT", '31507dbcc493c5ca55b34800df5b5f8cd46a6e6c03484cd7a8c6e4e368dd4879'),
    @('data-url', '字元對照表取自 mime（MIT）', "$github/hyperium/mime/v0.3.5/LICENSE-MIT", 'a302dc760d97dc623f8549327a3db1793dd22efc5cce07ec583c278c50b4c3b7'),
    @('fontdb', '字型比對改寫自 font-kit（MIT）', "$github/servo/font-kit/7da40df62c83168028db67b954e0483b42f03c95/LICENSE-MIT", '30fefc3a7d6a0041541858293bcbea2dde4caa4c0a5802f996a7f7e8c0085652', 'Copyright © 2018 The Pathfinder Project Developers.'),
    @('gpui_windows', '工作列捷徑清單，改寫自 Microsoft Windows-classic-samples（MIT）', "$github/microsoft/Windows-classic-samples/434f6002bdf9cf9829406c3ff2b33387982d6168/LICENSE", 'f382d4b316f02a792af477f9bea902c7745f20a0917c118710f6312053e9193b'),
    @('rand', '寬整數乘法，改寫自 LLVM compiler-rt（檔案同時載明新舊授權）', "$github/llvm/llvm-project/419dec71bf3d41874edfa9f59cbcba777b581582/compiler-rt/LICENSE.TXT", '84da0b2632d45749f68ac28bdb29a1ee1af85d9d0e9d94a0ffbc867f6bc0f0c4'),
    @('hdrhistogram', '移植自 HdrHistogram（公有領域或 BSD-2-Clause）', "$github/HdrHistogram/HdrHistogram/de84b0a7de2378abfc405da503bf4898e84ea98e/LICENSE.txt", '3f31696177dc9d15ba51f5449181501b504d6d8c5017e4c0ce6516c39e1791c9'),
    @('png、zune-jpeg', 'Paeth 濾波、霍夫曼解碼與整數乘法，改寫自 stb（MIT 或公有領域）', "$github/nothings/stb/5c205738c191bcb0abc65c4febfa9bd25ff35234/LICENSE", 'a25c57988e8e529594e07814608dfdddb36b562556383c8a43aa1e26e1a94524'),
    @('png', '熵的估算取自 oxipng（MIT）', "$github/shssoichiro/oxipng/9c2238201818c30dfadd51bdeba4acf5b48e4b52/LICENSE", 'fbd251bd50b001db93e2cb942e71a85a3befe6ddef659709e09d762d4e2c2a5a'),
    @('tiff', 'PackBits 壓縮，移植自 packbits（MIT）', "$github/skirridsystems/packbits/748019e063b5c7984eef87b0d12285c9eaa3effa/LICENSE", '6172d10dd938c50d2e474a8d080e03eb68a4daaedc827d4d8a3d7ad03bcc2ee2'),
    @('once_cell', '以 lazycell 為基礎（MIT）', "$github/indiv0/lazycell/b78f3f10c0d005b81d97011fd7f98fc3cdff5982/LICENSE-MIT", 'e42589d11fb4e2249fe23b66130a93c96aa6996cb34d06d8e36b5f242f7776ed'),
    @('inventory', '以 ghost 為基礎（MIT）', "$github/dtolnay/ghost/152216d137cd15c7da7504dfc73ffb8d53e01a56/LICENSE-MIT", '30fefc3a7d6a0041541858293bcbea2dde4caa4c0a5802f996a7f7e8c0085652'),
    @('rayon', '排序演算法來自 pdqsort（Zlib）', "$github/orlp/pdqsort/b1ef26a55cdb60d236a5cb199c4234c704f46726/license.txt", 'dfa6758e4a87209498a4994875a3fb86775df983ecb8f3496ef09117a2fe5959'),
    @('crossbeam-queue', '有界佇列改寫自 Dmitry Vyukov 的實作（BSD-2-Clause）', "$github/crossbeam-rs/crossbeam/d57d7f348c9f31bc39574b1deec8830fd137c49d/crossbeam-channel/LICENSE-THIRD-PARTY", 'ee7ca69b38c6aee24d2f14fc906f66d8ce49cb64b07d4dab67df34204d4f254f'),
    @('derive_more-impl', '`Self` 型別替換，改寫自 narrow（MIT）', "$github/mbrobbel/narrow/v0.11.1/LICENSE-MIT", '5d1e64a4ecf89655729f19e4c2c47fcb403c8e911270992f729f0e228df56673'),
    @('pin-project-internal', '產生的 `Drop` 檢查，改寫自 assert-impl（MIT）', "$github/upsuper/assert-impl/f503255b292ab0ba8d085b657f4065403cfa46eb/LICENSE", '33eb00096171ff39265fe4c38c45cd4eafa4b8317cc1b7e6d5ce33453b89616e'),
    @('pin-project-internal', '`self` 替換，改寫自 async-trait（MIT）', "$github/dtolnay/async-trait/0.1.35/LICENSE-MIT", '30fefc3a7d6a0041541858293bcbea2dde4caa4c0a5802f996a7f7e8c0085652'),
    @('winnow', '從 nom 分支而來（MIT）', "$github/rust-bakery/nom/51c3c4e44fa78a8a09b413419372b97b2cc2a787/LICENSE", 'e9f8a16f9ed6671fc411c5eb0d6c663b2da3d5ba0a4591ef0409688842903397'),
    @('color_quant', '修正與透明度處理，取自 pngnq 1.1 的 `neuquant32.c`', 'https://sourceforge.net/projects/pngnq/files/pngnq/1.1/', '641627c63ab4ebe370b6264b90f8081df3dbf1a635257c522e012bcc9ac3970c'),
    @('vswhom-sys', '`ext/vswhom.cpp` 的作者聲明（MIT，檔案沒有附全文）', 'https://github.com/nabijaczleweli/vswhom-sys.rs', 'b4ce878b75aa3696f18d5d36b2fa5e239b63b844b7ecfc561f7cae11ec303a84'),
    @('nu-ansi-term', '`src/rgb.rs` 註明大量取自 [coloriz](https://github.com/navierr/coloriz)（MIT）。該位置已無法取得，全文取自 crates.io 保存的 0.2.0 版；當時借用的是哪一版無法確認', 'https://static.crates.io/crates/coloriz/coloriz-0.2.0.crate', '066a6341c2a922847e836c33d9a20802cf9f16add29a26f19a84b6a07f4d1b8e')
)
# 來源無法直接下載成一份文字，因此保存在這裡；雜湊與上面釘選的不同就停止。
# 依序為 coloriz-0.2.0.crate（SHA-256 bc05e6b7db8b640b336a4854fa76d1ce20a139242f0288a93187818a60a8b47a）的 LICENSE、
# pngnq-1.1.tar.gz（SHA-256 c147fe0a94b32d323ef60be9fdcc9b683d1a82cd7513786229ef294310b5b6e2）的檔首、vswhom-sys 0.1.3 的檔首。
$saved = @'
MIT License

Copyright (c) 2021 navier

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
'@, @'
NeuQuant Neural-Net Quantization Algorithm
------------------------------------------

Copyright (c) 1994 Anthony Dekker

NEUQUANT Neural-Net quantization algorithm by Anthony Dekker, 1994.
See "Kohonen neural networks for optimal colour quantization"
in "Network: Computation in Neural Systems" Vol. 5 (1994) pp 351-367.
for a discussion of the algorithm.
See also  http://members.ozemail.com.au/~dekker/NEUQUANT.HTML

Any party obtaining a copy of these files from the author, directly or
indirectly, is granted, free of charge, a full and unrestricted irrevocable,
world-wide, paid up, royalty-free, nonexclusive right and license to deal
in this software and documentation files (the "Software"), including without
limitation the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons who receive
copies from any such party to do so, with the only requirement being
that this copyright notice remain intact.

Modified to process 32bit RGBA images.
Stuart Coyle 2004-2006

Rewritten by Kornel Lesiński (2009)
'@, @'
Author:   Jonathan Blow
Version:  1
Date:     31 August, 2018

This code is released under the MIT license, which you can find at

         https://opensource.org/licenses/MIT
'@
# IPOL 官方套件 gaussian_20131215.tgz（SHA-256 9458287a…9dfd）內 gaussian_conv_am.c 的檔首；授權可在 GPL 與 BSD 之間選擇，這裡採用 BSD。
$getreuer = 'Copyright (c) 2011-2013, Pascal Getreuer', 'All rights reserved.'

function Get-Hash([string]$Text) {
    $algorithm = [Security.Cryptography.SHA256]::Create()
    try { -join ($algorithm.ComputeHash($utf8.GetBytes($Text)) | ForEach-Object { $_.ToString('x2') }) } finally { $algorithm.Dispose() }
}
# 只整理換行、行尾空白與頭尾的空行，不更動文字。
function Format-Text([string]$Text) {
    $lines = $Text.TrimStart([char]0xFEFF).Replace("`r`n", "`n").Split("`n") | ForEach-Object { $_.TrimEnd(' ', "`t") }
    ($lines -join "`n").Trim("`n")
}
function Read-Text([string]$Path) { Format-Text ([IO.File]::ReadAllText($Path, $utf8)) }
function Sort-Ordinal([string[]]$Items) {
    # 兩種 PowerShell 的 [Array]::Sort 會選到不同的比較方式，因此使用 List。
    $sorted = New-Object Collections.Generic.List[string]
    foreach ($item in $Items) { if (-not $sorted.Contains($item)) { $sorted.Add($item) } }
    $sorted.Sort([StringComparer]::Ordinal)
    $sorted.ToArray()
}

# 相同的全文只列一次。
$script:texts = New-Object Collections.Generic.List[string]
$script:numbers = @{}
function Add-Text([string]$Text) {
    if (-not $Text) { throw '授權全文是空的' }
    if ($Text.Contains($fence)) { throw '授權全文含有分隔符號' }
    $hash = Get-Hash $Text
    if (-not $script:numbers.ContainsKey($hash)) {
        $script:texts.Add($Text)
        $script:numbers[$hash] = 'T{0:000}' -f $script:texts.Count
    }
    $script:numbers[$hash]
}

# 已在文件中的上游全文，雜湊相符就沿用，因此核對時不必連線。
$known = @{}
$current = if (Test-Path -LiteralPath $document) { [IO.File]::ReadAllText($document, $utf8).Replace("`r`n", "`n") } else { '' }
foreach ($block in [regex]::Matches($current, "(?ms)^$fence\n(.*?)\n$fence$")) { $known[(Get-Hash $block.Groups[1].Value)] = $block.Groups[1].Value }
foreach ($item in $saved) {
    $text = Format-Text $item
    $hash = Get-Hash $text
    if (@($derived | ForEach-Object { $_[3] }) -cnotcontains $hash) { throw "保存的授權全文與釘選的雜湊不符：$($text.Substring(0, 40))" }
    $known[$hash] = $text
}
function Get-Upstream([string]$Url, [string]$Hash) {
    if (-not $known.ContainsKey($Hash)) {
        if ($Check) { throw "文件中缺少釘選的上游授權檔：$Url" }
        $client = New-Object Net.WebClient
        try { $text = Format-Text ($utf8.GetString($client.DownloadData($Url))) } finally { $client.Dispose() }
        if ((Get-Hash $text) -cne $Hash) { throw "上游授權檔與釘選的雜湊不符：$Url" }
        $known[$Hash] = $text
    }
    $known[$Hash]
}

$commentRun = New-Object Text.RegularExpressions.Regex '(?m)(?:^[ \t]*//[^\n]*(?:\n|\z))+|/\*[\s\S]*?\*/', 'Compiled'
$claim = New-Object Text.RegularExpressions.Regex '(?i)copyright[^\n]{0,20}(\d{4}|©|\(c\))|(©|\(c\)) ?\d{4}|copyright (the |mozilla)|(is|are)? ?licensed under|all rights reserved|this software is copyright|permission is hereby granted|redistributions? (of source|in binary)|without any express or implied'
$marker = '^\s*(?:/\*[*!]?\s?|\*(?=\s|$)\s?|(?=//))(?://[/!]?\s?)?'
# 原始檔註解中的著作權與授權聲明。測試與範例不進入正式版。
function Get-Claims([string]$Folder) {
    $found = New-Object Collections.Generic.List[string]
    $queue = New-Object Collections.Generic.Queue[string]
    $queue.Enqueue($Folder)
    while ($queue.Count) {
        $next = $queue.Dequeue()
        foreach ($child in Sort-Ordinal ([IO.Directory]::GetDirectories($next))) {
            $name = [IO.Path]::GetFileName($child)
            # 內含另一個套件的資料夾由那個套件自己列出。
            if ($name -notin 'target', '.git', '.github', 'tests', 'test', 'benches', 'bench', 'examples', 'fuzz', 'scripts', 'ci', 'docs', 'testdata' -and
                -not (Test-Path -LiteralPath (Join-Path $child 'Cargo.toml'))) { $queue.Enqueue($child) }
        }
        foreach ($file in Sort-Ordinal ([IO.Directory]::GetFiles($next))) {
            if ($file -notmatch '\.(rs|h|c|hlsl|wgsl|in|inc)$') { continue }
            $text = [IO.File]::ReadAllText($file).Replace("`r`n", "`n")
            if ($text -notmatch 'opyright|icensed under|©|ermission is hereby|edistribution|express or implied') { continue }
            foreach ($run in $commentRun.Matches($text)) {
                if (-not $claim.IsMatch($run.Value)) { continue }
                # 去掉註解記號，保留內文與項目符號。
                $body = ($run.Value.Split("`n") | ForEach-Object { $_ -replace $marker, '' -replace '\s*\*/\s*$', '' }) -join "`n"
                $body = Format-Text $body
                # 很長的說明文件只取提到授權的段落。
                if ($run.Value -match '\A\s*//[/!]' -and $body.Split("`n").Count -gt 40) {
                    $body = (@($body -split "\n[ \t]*\n" | Where-Object { $claim.IsMatch($_) }) -join "`n`n")
                }
                if (-not $found.Contains($body)) { $found.Add($body) }
            }
        }
    }
    $found.ToArray()
}

$rustc = & rustc --version
if ($LASTEXITCODE -ne 0 -or $rustc -notmatch "^rustc $([regex]::Escape($toolchain)) ") { throw "需要 rustc $toolchain，目前是 $rustc" }
$packages = @{}
foreach ($package in ((Invoke-Cargo @('metadata', '--locked', '--offline', '--filter-platform', $platform, '--format-version', '1')) | ConvertFrom-Json).packages) {
    $packages["$($package.name) $($package.version)"] = $package
}
function Get-Tree([string]$Edges) {
    $lines = Invoke-Cargo @('tree', '--locked', '--offline', '--target', $platform, '-e', $Edges, '--prefix', 'none', '-f', '{p}')
    $names = foreach ($line in $lines) { if ($line -match '^(\S+) v(\S+)' -and $Matches[1] -cne 'folderhelm') { "$($Matches[1]) $($Matches[2])" } }
    Sort-Ordinal $names
}
$runtime = Get-Tree 'normal,no-proc-macro'
$building = @(Get-Tree 'normal,build' | Where-Object { $runtime -cnotcontains $_ })
$features = Invoke-Cargo @('tree', '--locked', '--offline', '--target', $platform, '-e', 'normal,build', '--prefix', 'none', '-f', '{p}|{f}')
$features = Get-Hash ((Sort-Ordinal @($features | Where-Object { $_ -match '\S' -and $_ -notmatch '^folderhelm ' } | ForEach-Object { $_ -replace ' \(\*\)$', '' })) -join "`n")
if ($features -cne $reviewed) { throw "套件版本或功能已改變，請重新檢視改寫自其他專案的部分，再把 `$reviewed 改成 $features" }
$testing = @(Get-Tree 'all' | Where-Object { $runtime -cnotcontains $_ -and $building -cnotcontains $_ })

function Get-Entry([string]$Key) {
    $package = $packages[$Key]
    $folder = Split-Path -Parent $package.manifest_path
    $declared = ([string]$package.license) -replace '\s*/\s*', ' OR '
    if (-not $elections.ContainsKey($declared)) { throw "$Key 的授權「$declared」還沒有決定如何採用" }
    $elected = @($elections[$declared])

    $files = @(Get-ChildItem -LiteralPath $folder -Recurse -File -Depth 3 | Where-Object {
            $_.Name -match '^(licen[cs]e|copying|copyright|notice|unlicense|authors|patents)' -and $_.Extension -notin '.rs', '.html' -and
            $_.DirectoryName.Substring($folder.Length) -notmatch '\\(target|tests|scripts|examples|benches)(\\|$)' -and
            ($_.DirectoryName -ceq $folder -or -not (Test-Path -LiteralPath (Join-Path $_.DirectoryName 'Cargo.toml')))
        } | ForEach-Object { $_.FullName })
    $contents = New-Object Collections.Generic.List[string]
    foreach ($file in $(if ($files.Count) { Sort-Ordinal $files })) {
        $name = [IO.Path]::GetFileName($file).ToUpperInvariant()
        $specific = @($named.Keys | Where-Object { $name.Contains($_) }) | Select-Object -First 1
        if ($specific -and $elected -cnotcontains $named[$specific]) { continue }
        $text = Read-Text $file
        # Windows 取出 git 的符號連結時，內容只剩目標路徑。
        if ($text -match '\A\.\./[\w./-]+\z') { $text = Read-Text (Join-Path (Split-Path -Parent $file) $text) }
        $contents.Add($text)
    }
    $source = "https://crates.io/crates/$($package.name)/$($package.version)"
    if ($package.source -match '^git\+(?<url>[^?#]+)[^#]*#(?<commit>[0-9a-f]{40})$') { $source = "$($Matches.url)/tree/$($Matches.commit)" }
    $extra = ''
    if (-not $contents.Count) {
        $group = $package.name -replace '^(accesskit|lyon|profiling)[_-].*$', '$1'
        if (-not $upstream.ContainsKey($group)) { throw "$Key 沒有附授權檔，也沒有釘選的上游來源" }
        foreach ($pin in $upstream[$group]) { $contents.Add((Get-Upstream $pin[0] $pin[1])) }
        $extra = '；套件未附授權檔，全文取自 ' + (@($upstream[$group] | ForEach-Object { "<$($_[0])>" }) -join '、')
    }
    foreach ($license in $elected) {
        if (-not @($contents | Where-Object { $_ -match $evidence[$license] }).Count) { throw "$Key 找不到 $license 的全文" }
    }
    $ids = @($contents | ForEach-Object { Add-Text $_ } | Select-Object -Unique)
    $claims = @(foreach ($text in Get-Claims $folder) { Add-Text $text }) | Where-Object { $ids -cnotcontains $_ } | Select-Object -Unique
    "- **$Key**｜$declared$(if (($elected -join ' AND ') -cne $declared) { "，採用 $($elected -join ' AND ')" })｜全文 $($ids -join '、')$(if ($claims) { "｜原始檔聲明 $(@($claims) -join '、')" })｜<$source>$extra"
}
$runtimeEntries = @($runtime | ForEach-Object { Get-Entry $_ })
$buildingEntries = @($building | ForEach-Object { Get-Entry $_ })

# Rust 工具鏈附的標準程式庫聲明，涵蓋所有平台。
$sysroot = & rustc --print sysroot
$html = [IO.File]::ReadAllText((Join-Path $sysroot 'share\doc\rust\COPYRIGHT-library.html'), $utf8).Replace("`r`n", "`n")
$plain = { param([string]$Part) Format-Text ([Net.WebUtility]::HtmlDecode(($Part -replace '<[^>]+>', ''))) }
$sections = @([regex]::Split($html, '(?=<h3>)'))
$intro = (& $plain ($sections[0] -replace '(?s)\A.*?(?=<h2 id="longer-version")', '')) -replace '\n[ \t]*(\n[ \t]*)+', "`n`n"
$standardIntro = Add-Text $intro
$standard = @(foreach ($section in $sections | Select-Object -Skip 1) {
        $name = (& $plain ([regex]::Match($section, '(?s)<h3>(.*?)</h3>').Groups[1].Value)) -replace '^\W+', ''
        $license = & $plain ([regex]::Match($section, '<b>License:</b>(.*?)</p>').Groups[1].Value)
        $ids = @([regex]::Matches($section, '(?s)<pre>(.*?)</pre>') | ForEach-Object { Add-Text (& $plain $_.Groups[1].Value) } | Select-Object -Unique)
        "- $name｜$($license.Trim())｜$(if ($ids) { "全文 $($ids -join '、')" } else { '工具鏈沒有附上全文' })"
    })
if ($standard.Count -lt 10) { throw '無法解讀 Rust 標準程式庫的聲明' }

$listed = @($runtime + $building | ForEach-Object { $_.Split(' ')[0] })
$derivedEntries = @(foreach ($item in $derived) {
        foreach ($name in $item[0].Split('、')) { if ($listed -cnotcontains $name) { throw "$name 已不在相依中，請移除它的改寫來源" } }
        # 其他套件的聲明已有同一份全文時直接引用。
        $id = if ($script:numbers.ContainsKey($item[3])) { $script:numbers[$item[3]] } else { Add-Text (Get-Upstream $item[2] $item[3]) }
        "- **$($item[0])**｜$($item[1])$(if ($item.Count -gt 4) { "｜原始檔聲明：$($item[4])" })｜全文 $id｜<$($item[2])>"
    })
$simplified = (Read-Text (Join-Path $sysroot 'share\doc\rust\licenses\BSD-2-Clause.txt')) -replace '\A[^\n]*\n+', ''
$derivedEntries += "- **resvg**｜高斯模糊，依 Pascal Getreuer 的實作（可選 GPL-3.0-or-later 或 Simplified BSD，採用後者）｜全文 $(Add-Text (($getreuer -join "`n") + "`n`n" + $simplified))｜<https://www.ipol.im/pub/art/2013/87/>"
$zed = $packages['gpui 0.2.2']
if ($zed.source -notmatch '#(?<commit>[0-9a-f]{40})$') { throw '找不到 GPUI 的 commit' }
$zedCommit = $Matches.commit
$apache = Add-Text (Read-Text (Join-Path (Split-Path -Parent $zed.manifest_path) '..\..\LICENSE-APACHE'))

$output = New-Object Collections.Generic.List[string]
$output.Add(@"
# 第三方聲明

FolderHelm 自己的原始碼採用 MIT 授權，見 ``LICENSE``。本檔列出 Windows x64 正式版內含的第三方程式、各自的授權與全文；它們的授權不因 FolderHelm 採用 MIT 而改變。

This software is based in part on the work of the Independent JPEG Group.

**本文件依來源彙整，尚未經過法律審核。** 專案擁有者決定保留以下八項來源及未決事項，於驗收通過後發行本版。此決定不改變第三方的授權條款。

## 散布範圍與來源註記

1. **Windows 執行階段**：Windows 安裝版主程式以 +crt-static 靜態連結 Microsoft C 執行階段（MSVC、UCRT），適用 Microsoft 的相關授權條款，未另附 VC++ 可轉散發套件。安裝器和更新助手由 Velopack 提供，依附錄中 Velopack 的 MIT 授權列出。此處未判斷建置工具本身的授權資格。
2. **授權無法確認的小段程式**：套件註明了來源，但找不到可附上的授權全文，或無法確認條款是否適用。下列八項保留原始來源、改寫與未決事項。FolderHelm 的 MIT 授權僅適用於本專案自有程式碼。
   - fastrand 的 128 位元乘法，改寫自 craigster0 的回答（CC BY-SA 4.0）：<https://stackoverflow.com/a/28904636>
   - resvg 的快速捨入，取自 RHER WOLF 的回答（CC BY-SA 4.0）：<https://stackoverflow.com/a/42386149>
   - image 的 RGBA 混合，參考 Paul d'Aoust 的回答（CC BY-SA 4.0）：<https://stackoverflow.com/a/11163848>
   - zune-jpeg 的 AVX2 矩陣轉置，改寫自已失效的網頁，作者與授權不明：<https://newbedev.com/transpose-an-8x8-float-using-avx-avx2>
   - fastrand 的範圍取樣，改寫自 Daniel Lemire 的文章，頁面沒有載明程式碼授權：<https://lemire.me/blog/2016/06/30/fast-random-shuffling/>
   - image-webp 的 VP8 算術編碼器，直譯自 RFC 6386 第 7.3 節。該文件屬獨立提交，IETF 的 BSD 條款是否適用無法確認：<https://www.rfc-editor.org/rfc/rfc6386>
   - lyon_geom 的二次方程式求根，註明出自《Numerical Recipes》第 184 頁，書籍沒有開放授權。
   - kurbo 的二次曲線弧長，註明經原作者同意改寫，沒有附條款：<http://www.malczak.linuxpl.com/blog/quadratic-bezier-curve-length/>

## 範圍與方法

- 範圍是 ``Cargo.lock`` 鎖定的 $platform 正式建置，工具鏈為 Rust $toolchain。執行階段套件 $($runtime.Count) 個；建置腳本與程序巨集 $($building.Count) 個，它們產生的程式碼可能進入執行檔，因此一併列出。
- 只在測試時使用的 $($testing.Count) 個套件不進入正式版，不列全文：$($testing -join '、')。
- 可選擇的授權以 MIT 優先；沒有 MIT 時，採用清單中標示的那一種。以 AND 連接的每一項都列出。
- 全文取自該版本套件附隨的授權、著作權、聲明與作者檔，只整理換行與行尾空白；相同的全文只列一次。「原始檔聲明」是原始碼註解中另外記載的著作權或授權文字，其中可能包含沒有編譯進 Windows 版的部分。
- 產生與核對方式見 README 的「授權」。

## 不屬於套件的內容

- **``src/ui/text_input.rs``**：改寫自 GPUI 官方範例 ``crates/gpui/examples/input.rs``，沿用 Apache-2.0，全文 $apache。檔首註明來源與改動。鎖定的 zed 原始碼根目錄沒有 NOTICE 檔。來源 <https://github.com/zed-industries/zed/tree/$zedCommit>。
- **GPUI 的著色器與 Windows 資訊清單**：編譯進執行檔，屬於 gpui 與 gpui_windows，沿用 Apache-2.0，全文 $apache。
- **字型與圖片**：正式版沒有內嵌。GPUI 的 IBM Plex Sans 與 Lilex 字型只供它自己的測試使用。
- **Microsoft C 執行階段**：見「散布範圍與來源註記」。Windows 系統程式庫由作業系統提供，沒有隨附。

## 套件中改寫自其他專案的部分

套件註明了來源，但沒有附上對方的授權全文，因此另外補上。標示「改寫」或「移植」的部分已由套件作者修改。上游沒有註明借用版本時，採用查核當時的授權檔。

"@)
$output.AddRange([string[]]$derivedEntries)
$output.Add("`n## 執行階段套件（$($runtime.Count)）`n")
$output.AddRange([string[]]$runtimeEntries)
$output.Add("`n## 建置腳本與程序巨集（$($building.Count)）`n")
$output.AddRange([string[]]$buildingEntries)
$output.Add("`n## Rust 標準程式庫（$toolchain）`n`n依工具鏈附的 ``COPYRIGHT-library.html`` 完整列出，包含沒有用在 Windows 的部分。標準程式庫本身可選 Apache-2.0 或 MIT，採用 MIT；說明見 $standardIntro。`n")
$output.AddRange([string[]]$standard)
$output.Add("`n## 全文（$($script:texts.Count)）")
for ($index = 0; $index -lt $script:texts.Count; $index++) {
    $output.Add("`n### $('T{0:000}' -f ($index + 1))`n`n$fence`n$($script:texts[$index])`n$fence")
}
$result = ($output -join "`n").Replace("`r`n", "`n") + "`n"

if ($Check) {
    if ($result -cne $current) { throw 'THIRD-PARTY-NOTICES.md 與鎖定的相依不一致，請重新產生並審閱' }
}
else { [IO.File]::WriteAllText($document, $result, $utf8) }
[pscustomobject]@{
    Runtime = $runtime.Count; Building = $building.Count; Testing = $testing.Count
    Standard = $standard.Count; Texts = $script:texts.Count; Characters = $result.Length
}
