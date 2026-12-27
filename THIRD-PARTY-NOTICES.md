# 第三方聲明（草稿）

**狀態：尚未完成，不能隨發行檔散布，也不代表已符合授權要求。** 這是依鎖定的相依離線整理的盤點，供裁決使用。授權名稱取自各套件自己的宣告，沒有逐一核對原始碼。

範圍是 Windows x64 正式版（`Cargo.lock` 目前的內容）。目前的安裝套件只有主程式，沒有附上本檔。

## 必須先裁決

| 項目 | 已核實 | 待裁決或待核 |
|---|---|---|
| `zlog`、`ztracing`、`ztracing_macro` 0.1.0 | 都來自 zed `b962c0ab`，宣告 GPL-3.0-or-later。路徑是 `gpui` → `sum_tree` → `ztracing` → 另外兩個。前兩個是執行階段的相依，`ztracing_macro` 只在編譯時使用。`sum_tree` 以它標註多個函式；預設建置中，這個標註原樣傳回程式碼 | 是否影響整個執行檔的授權。在成品中找不到這些名稱，**不能**證明沒有包含或不受約束 |
| `gpui_shared_string`、`gpui_util` 0.1.0 | 來自同一個 zed 版本，套件沒有標示授權，但資料夾附有 `LICENSE-APACHE` | 是否以 Apache-2.0 看待 |
| FolderHelm 本身 | 沒有 LICENSE 檔，`Cargo.toml` 也沒有標示 | 由擁有者決定，本檔不代為宣告 |
| `src/ui/text_input.rs` | 改寫自 GPUI 範例 `crates/gpui/examples/input.rs`（Apache-2.0），檔首已註明來源與改動 | 發行時附上 Apache-2.0 全文的方式 |
| Rust 標準程式庫與 Microsoft C 執行階段 | 靜態連結在執行檔中，不在下列清單 | 各自的聲明與散布條件 |

GPUI 原始碼中的 IBM Plex Sans 與 Lilex 字型只供它的測試使用；已比對本機建置的執行檔，沒有包含這兩個字型檔。

## 其他待辦

- 各授權的全文與著作權聲明還沒有彙整。寬鬆授權通常也要求隨成品附上。
- 下列執行階段的套件，在取得的原始碼中沒有授權檔，須由來源補查：accesskit 0.24.1、accesskit_consumer 0.37.0、accesskit_windows 0.33.1、lyon 1.0.19、lyon_algorithms 1.0.22、lyon_geom 1.0.20、lyon_path 1.0.19、lyon_tessellation 1.0.23、profiling 1.0.18、seahash 4.1.0、stacksafe 0.1.4、svg_fmt 0.4.5、taffy 0.12.2。
- 本機的執行階段套件都沒有名為 NOTICE 的檔案。只檢查檔名，沒有檢查各原始檔的檔首。
- 可選擇的授權（例如 `Apache-2.0 OR MIT`）尚未決定採用哪一種。

## 執行階段（276）

會連結到執行檔的套件。鎖定的版本更新後必須重新整理。

- **Apache-2.0 OR MIT**（180）：accesskit 0.24.1、accesskit_consumer 0.37.0、accesskit_windows 0.33.1、anyhow 1.0.105、arrayvec 0.7.9、async-channel 2.5.0、async-compression 0.4.55、async-task 4.8.0、atomic 0.5.3、backtrace 0.3.77、base64 0.22.1、bit_field 0.10.4、bitflags 1.3.2、bitflags 2.13.2、block-buffer 0.10.4、bzip2 0.6.1、cfg-if 1.0.5、chrono 0.4.46、compression-codecs 0.4.50、compression-core 0.4.34、concurrent-queue 2.5.0、cpufeatures 0.2.17、crc32fast 1.5.6、crossbeam-deque 0.8.8、crossbeam-epoch 0.9.21、crossbeam-queue 0.3.14、crossbeam-utils 0.8.23、crypto-common 0.1.7、ctor 1.0.15、data-url 0.3.2、digest 0.10.7、dyn-clone 1.0.20、ed25519 2.2.3、either 1.19.0、equivalent 1.0.3、erased-serde 0.4.12、etagere 0.2.15、euclid 0.22.14、event-listener 5.4.2、event-listener-strategy 0.5.4、fastrand 2.5.0、fdeflate 0.3.7、fixedbitset 0.5.9、flate2 1.1.11、flume 0.12.0、form_urlencoded 1.2.3、futures 0.3.34、futures-channel 0.3.34、futures-concurrency 7.7.1、futures-core 0.3.34、futures-executor 0.3.34、futures-io 0.3.34、futures-lite 2.7.0、futures-sink 0.3.34、futures-task 0.3.34、futures-util 0.3.34、getrandom 0.3.4、getrandom 0.4.4、gif 0.14.2、half 2.7.1、hash32 0.3.1、hashbrown 0.16.1、hashbrown 0.17.2、heapless 0.9.4、home 0.5.12、http 1.6.0、idna 1.1.0、idna_adapter 1.2.2、image 0.25.10、image-webp 0.2.5、indexmap 2.15.0、inventory 0.3.29、itertools 0.14.0、itoa 1.0.19、kurbo 0.13.2、lazy_static 1.5.1、libc 0.2.192、link-section 0.19.5、lock_api 0.4.14、log 0.4.35、lyon 1.0.19、lyon_algorithms 1.0.22、lyon_geom 1.0.20、lyon_path 1.0.19、lyon_tessellation 1.0.23、memmap2 0.9.12、multiversion 0.8.1、num-traits 0.2.19、num_cpus 1.17.0、once_cell 1.21.4、parking 2.2.1、parking_lot 0.12.5、parking_lot_core 0.9.12、percent-encoding 2.3.2、pin-project 1.2.0、pin-project-lite 0.2.19、png 0.17.16、png 0.18.1、pollster 0.2.5、pollster 0.4.0、polycool 0.4.0、ppv-lite86 0.2.21、profiling 1.0.18、psm 0.1.32、qoi 0.4.1、quick-error 2.0.1、rand 0.9.5、rand_chacha 0.9.0、rand_core 0.9.5、rayon 1.12.0、rayon-core 1.13.0、ref-cast 1.0.27、regex 1.13.2、regex-automata 0.4.19、regex-syntax 0.8.12、resvg 0.46.0、roxmltree 0.21.3、rustc-demangle 0.1.28、rustc-hash 2.1.5、scopeguard 1.2.0、serde 1.0.230、serde_core 1.0.230、serde_fmt 1.1.0、serde_json 1.0.157、serde_urlencoded 0.7.1、sha2 0.10.9、signature 2.2.0、simplecss 0.2.2、siphasher 1.0.6、smallvec 1.16.7、smol_str 0.3.7、stable_deref_trait 1.2.1、stacker 0.1.25、static_assertions 1.1.0、svg_fmt 0.4.5、svgtypes 0.16.2、target-features 0.1.6、thiserror 1.0.69、thiserror 2.0.24、thread_local 1.1.10、ttf-parser 0.25.1、typeid 1.0.3、typenum 1.20.1、unicode-bidi 0.3.18、unicode-bidi-mirroring 0.4.0、unicode-ccc 0.4.0、unicode-script 0.5.9、unicode-segmentation 1.14.0、unicode-vo 0.1.0、url 2.5.9、usvg 0.46.0、utf8_iter 1.1.0、utf_types 1.0.0、uuid 1.30.0、value-bag 1.14.1、value-bag-serde1 1.14.1、waker-fn 1.2.0、web-time 1.1.0、weezl 0.1.12、windows 0.61.3、windows 0.62.2、windows-collections 0.2.0、windows-collections 0.3.2、windows-core 0.61.2、windows-core 0.62.2、windows-future 0.2.1、windows-future 0.3.2、windows-link 0.1.3、windows-link 0.2.1、windows-numerics 0.2.0、windows-numerics 0.3.1、windows-registry 0.5.3、windows-result 0.3.4、windows-result 0.4.1、windows-strings 0.4.2、windows-strings 0.5.1、windows-sys 0.61.2、windows-threading 0.1.0、windows-threading 0.2.1、zeroize 1.9.2
- **MIT**（37）：bytes 1.12.2、color_quant 1.1.0、core_maths 0.1.1、derive_more 2.1.1、fax 0.2.7、float-cmp 0.9.0、float_next_after 1.0.0、fontdb 0.23.0、generic-array 0.14.7、grid 1.0.1、http-body 1.1.0、imagesize 0.14.0、libm 0.2.16、nu-ansi-term 0.50.3、pico-args 0.5.0、postage 0.5.0、rgb 0.8.53、rustybuzz 0.20.1、schemars 1.2.3、seahash 4.1.0、sharded-slab 0.1.7、simd-adler32 0.3.10、slab 0.4.12、spin 0.10.1、spin 0.9.9、strict-num 0.1.1、strum 0.27.2、taffy 0.12.2、tiff 0.11.3、tracing 0.1.45、tracing-core 0.1.37、tracing-log 0.2.0、tracing-subscriber 0.3.24、which 6.0.3、winsafe 0.0.19、xmlwriter 0.1.0、zmij 1.0.23
- **Unicode-3.0**（15）：icu_collections 2.4.0、icu_locale_core 2.4.0、icu_normalizer 2.4.0、icu_normalizer_data 2.4.0、icu_properties 2.4.0、icu_properties_data 2.4.0、icu_provider 2.4.0、litemap 0.8.3、potential_utf 0.1.6、tinystr 0.8.5、writeable 0.6.4、yoke 0.8.4、zerofrom 0.1.8、zerotrie 0.2.5、zerovec 0.11.9
- **Apache-2.0**（9）：collections 0.1.0、gpui 0.2.2、gpui_platform 0.1.0、gpui_windows 0.1.0、http_client 0.1.0、refineable 0.1.0、scheduler 0.1.0、stacksafe 0.1.4、sum_tree 0.1.0
- **Apache-2.0 OR MIT OR Zlib**（8）：bytemuck 1.25.2、miniz_oxide 0.8.9、miniz_oxide 0.9.1、raw-window-handle 0.6.2、tinyvec 1.13.3、zune-core 0.5.6、zune-inflate 0.2.56、zune-jpeg 0.5.19
- **BSD-3-Clause**（8）：curve25519-dalek 4.1.3、ed25519-dalek 2.2.0、exr 1.74.3、lebe 0.5.3、sha1_smol 1.0.1、subtle 2.6.1、tiny-skia 0.11.4、tiny-skia-path 0.11.4
- **MIT OR Unlicense**（4）：aho-corasick 1.1.5、byteorder 1.5.1、byteorder-lite 0.1.0、memchr 2.8.4
- **Apache-2.0 OR BSD-3-Clause**（2）：moxcms 0.8.2、pxfm 0.2.4
- **GPL-3.0-or-later**（2）：zlog 0.1.0、ztracing 0.1.0
- **Zlib**（2）：foldhash 0.2.0、slotmap 1.1.1
- **未標示**（2）：gpui_shared_string 0.1.0、gpui_util 0.1.0
- **(MIT OR Apache-2.0) AND Unicode-3.0**（1）：unicode-properties 0.1.5
- **0BSD OR Apache-2.0 OR MIT**（1）：adler2 2.0.1
- **Apache-2.0 OR BSD-2-Clause OR MIT**（1）：zerocopy 0.8.66
- **Apache-2.0 OR BSL-1.0**（1）：ryu 1.0.23
- **Apache-2.0 OR CC0-1.0 OR MIT-0**（1）：dunce 1.0.5
- **BSD-2-Clause**（1）：arrayref 0.3.9
- **bzip2-1.0.6**（1）：libbz2-rs-sys 0.2.8

## 只在建置時使用（59）

建置腳本、程序巨集與它們的相依。產生的程式碼可能進入執行檔，是否需要聲明待核。

- **Apache-2.0 OR MIT**（36）：autocfg 1.5.2、cc 1.16.0、curve25519-dalek-derive 0.1.1、displaydoc 0.2.7、enumn 0.1.14、find-msvc-tools 0.1.18、futures-macro 0.3.34、heck 0.5.0、linktime-proc-macro 0.2.3、multiversion-macros 0.8.1、object 0.39.1、pin-project-internal 1.2.0、proc-macro-error-attr2 2.0.0、proc-macro-error2 2.0.1、proc-macro2 1.0.112、profiling-procmacros 1.0.18、quote 1.0.47、ref-cast-impl 1.0.27、rustc_version 0.4.1、semver 1.0.28、serde_derive 1.0.230、serde_derive_internals 0.30.0、serde_spanned 1.1.3、shlex 2.0.1、syn 2.0.119、syn 3.0.10、thiserror-impl 1.0.69、thiserror-impl 2.0.24、toml 1.2.3+spec-1.1.0、toml_datetime 1.1.3+spec-1.1.0、toml_parser 1.1.7+spec-1.1.0、toml_writer 1.2.0+spec-1.1.0、unicode-xid 0.2.6、version_check 0.9.5、windows-implement 0.60.2、windows-interface 0.59.3
- **MIT**（11）：convert_case 0.10.0、derive_more-impl 2.1.1、embed-resource 3.0.12、schemars_derive 1.2.3、strum_macros 0.27.2、synstructure 0.14.0、tracing-attributes 0.1.32、vswhom 0.1.0、vswhom-sys 0.1.3、winnow 1.0.5、winreg 0.56.0
- **Apache-2.0**（5）：derive_refineable 0.1.0、gpui_macros 0.1.0、perf 0.1.0、stacksafe-macro 0.1.4、util_macros 0.1.0
- **Unicode-3.0**（3）：yoke-derive 0.8.4、zerofrom-derive 0.1.8、zerovec-derive 0.11.7
- **(MIT OR Apache-2.0) AND Unicode-3.0**（1）：unicode-ident 1.0.27
- **Apache-2.0 OR BSD-2-Clause OR MIT**（1）：zerocopy-derive 0.8.66
- **Apache-2.0 WITH LLVM-exception**（1）：ar_archive_writer 0.5.5
- **GPL-3.0-or-later**（1）：ztracing_macro 0.1.0

## 只在測試時使用（12）

不在正式建置中。

- **Apache-2.0 OR MIT**（11）：bit-set 0.8.0、bit-vec 0.8.0、fnv 1.0.7、proptest 1.10.0、proptest-macro 0.5.0、quick-error 1.2.3、rand_xorshift 0.4.0、rusty-fork 0.3.1、tempfile 3.27.0、unarray 0.1.4、wait-timeout 0.2.1
- **MIT**（1）：convert_case 0.11.0

## 重新整理

離線執行，不更動相依：

```powershell
cargo tree --locked --offline --target x86_64-pc-windows-msvc -e normal,no-proc-macro --prefix none -f "{p} {l}"
cargo tree --locked --offline --target x86_64-pc-windows-msvc -e normal,build --prefix none -f "{p} {l}"
cargo tree --locked --offline --target x86_64-pc-windows-msvc -e all --prefix none -f "{p} {l}"
```

第一個是執行階段；第二個多出的是建置時使用；第三個再多出的只在測試時使用。
