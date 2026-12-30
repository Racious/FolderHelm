# FolderHelm

FolderHelm 是以 Rust 和 GPUI 製作的 Windows 檔案瀏覽器，可用預設程式開啟檔案，本身不修改檔案。首次使用請至 [GitHub Releases](https://github.com/Racious/FolderHelm/releases/latest) 下載並執行 `FolderHelm-win-Setup.exe`。0.1.0 原型需手動安裝一次。

## 環境

| 項目 | 版本 |
|---|---|
| 作業系統 | Windows 10／11 x64（實測機為 Windows 11 Pro 10.0.26300） |
| Rust | stable-x86_64-pc-windows-msvc，rustc／cargo 1.95.0 |
| 建置工具 | Visual Studio C++ Build Tools 與 Windows SDK |
| GPUI | zed-industries/zed `ac5af8b9e1ea3f7922fbabefe409c05b8766135c`（2026-09-01 的 main） |

GPUI 固定在上述官方 commit，未使用第三方 fork。這是上游把 `zlog`、`ztracing`、`ztracing_macro` 由 GPL-3.0-or-later 改為 Apache-2.0 的合併（[zed#63573](https://github.com/zed-industries/zed/pull/63573)）；較早的版本會帶入 GPL 相依，**不要往回移**。上游在這個 commit 標示的工具鏈是 1.97.1，本專案實測可用 1.95.0 編譯，但上游不保證；crates.io 的 `gpui 0.3.0` 用到 1.95.0 尚未穩定的功能，須先升級工具鏈。

依目前鎖定的版本盤點，相依中沒有 GPL 套件。來源與授權見「授權」。

## 授權

| 範圍 | 授權 |
|---|---|
| FolderHelm 自己的原始碼 | [MIT](LICENSE)，Copyright (c) 2026 Racious |
| `src/ui/text_input.rs` | 改寫自 GPUI 官方範例 `crates/gpui/examples/input.rs`，該檔沿用 **Apache-2.0**，檔首註明來源與改動 |
| GPUI、其他相依套件、Rust 標準程式庫與 Microsoft C 執行階段 | 各自的授權，**不因本專案採用 MIT 而改變**，見 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) |

兩份文件的全文都編譯進執行檔，在「設定」按「授權資訊」即可離線閱讀，因此單獨散布執行檔或安裝套件時也會一併附上。

第三方聲明保留八項來源註記，適用條款仍有未決之處。專案擁有者接受本版保留註記發行，尚未完成法律審核。

更新相依或工具鏈後，重新產生並核對第三方聲明：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\collect-notices.ps1
```

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\collect-notices.ps1 -Check
```

第一個指令只在缺少已釘選的上游授權檔時連線；第二個完全離線，只比對而不寫檔。內容須由人審閱後才能提交。

## 建置與測試

```powershell
cargo build --locked
```

```powershell
cargo test --locked
```

安裝套件的建置見「安裝套件」。首次建置會下載 zed 原始碼庫，需要數分鐘。

## 執行

| 指令 | 用途 |
|---|---|
| `folderhelm.exe` | 開啟使用者資料夾 |
| `folderhelm.exe <資料夾路徑>` | 開啟指定資料夾 |
| `folderhelm.exe --demo-100k` | 開啟記憶體中的 100,000 筆示範資料，不寫入磁碟 |
| `folderhelm.exe <路徑或 --demo-100k> --measure` | 量測載入、排序與捲動，印出結果後結束 |
| `folderhelm.exe --probe <隔離樣本資料夾>` | 平台能力探測視窗 |

執行檔在 `target\debug`；加上 `--release` 建置則在 `target\release`。效能請以 release 版為準。

release 版沒有主控台，要看到量測結果或錯誤訊息，需把輸出接到管線：

```powershell
target\release\folderhelm.exe --demo-100k --measure 2>&1 | Out-Host
```

## 鍵盤

| 按鍵 | 動作 |
|---|---|
| ↑ ↓ ← → PageUp PageDown Home End | 移動選取；多欄檢視中，↑ ↓ 移動一排 |
| Ctrl+滾輪 | 在清單上逐級切換檢視 |
| Enter | 進入選取的資料夾，或用預設程式開啟檔案 |
| 選單鍵或 Shift+F10 | 在清單開啟選取項目的右鍵選單，未選取時開啟空白處選單 |
| 選單中的 ↑ ↓、Home、End | 移動到上一項、下一項、第一項或最後一項 |
| 選單中的 Enter、→、← | Enter 執行或展開，→ 展開子選單，← 返回上一層 |
| 選單中的 Esc、Tab | Esc 返回上一層或關閉主選單，Tab 直接關閉 |
| Alt+← 或 Backspace、Alt+→、Alt+↑ | 上一頁、下一頁、上一層 |
| Ctrl+L 或 Alt+D | 編輯路徑 |
| Ctrl+F | 輸入篩選或搜尋文字。沒有預覽時按 Esc 清除 |
| 圖片預覽中的 Esc | 只收起預覽，保留篩選。移出該項再移回即可重新預覽。其他按鍵收起預覽後仍可照常操作 |
| F5 | 重新整理 |
| Ctrl+T、Ctrl+W | 新增、關閉分頁 |
| Ctrl+Tab、Ctrl+Shift+Tab | 切換到右側、左側的分頁 |
| Ctrl+, | 開啟設定 |

## 瀏覽

- **右鍵選單**：在六種檢視或搜尋結果中，右鍵先選取項目。可開啟、在檔案總管中顯示、複製完整路徑或名稱（含副檔名）。資料夾還可在新分頁開啟。選「在檔案總管中顯示」會在上一層選取該項目。
- **清單空白處**：按右鍵取消選取，可重新整理、排序、切換檢視或複製目前路徑。再選同一排序欄位可反轉順序。左鍵點外面、捲動、清單更新或切換分頁時會關閉選單。
- **路徑列**：點選任一層即可前往，磁碟固定在最左側；路徑較長時以滾輪捲動。按鉛筆圖示、路徑列空白處或 Ctrl+L 可手動輸入。
- **檢視**：詳細資料、清單、小圖示、中圖示、大圖示、特大圖示，可用上方按鈕、底部滑桿與加減按鈕，或 Ctrl+滾輪切換。切換時不重新讀取資料夾，排序、搜尋與選取維持不變。檔案種類以內建圖示區分。
- **縮圖**：中圖示以上的檢視會顯示本機 JPEG、PNG 與靜態 WebP 的縮圖，在背景讀取。可用上方的「縮圖」逐分頁開關。圖片超過 32 MiB、任一邊超過 16,384 像素、總像素超過 4,000 萬、解碼所需記憶體過大，或內容損壞、為動態圖片時，顯示一般圖示。標示為僅存於雲端的檔案不讀取，也顯示一般圖示。縮圖只保留在記憶體，按 F5 重新讀取。
- **圖片預覽**：在六種檢視或子資料夾搜尋結果中，將游標停在圖片項目上約 350 毫秒便會開始讀取，不必選取。游標旁會顯示完整圖片、依 EXIF 方向校正後的原圖像素尺寸與檔案大小。圖片區最多 1280×720 邏輯像素，依視窗空間等比縮小，不放大超過原圖的實體像素。移開游標、點擊或捲動即可收起。「預覽」與「縮圖」可分別切換，每個新分頁預設開啟預覽。
- **排序**：由右上方的選單選擇名稱、修改日期、類型或大小，旁邊的按鈕切換遞增與遞減。詳細資料也可點選欄位標題，再點一次則反向。資料夾沒有大小，依大小遞增時排在最前面。
- **篩選與搜尋**：預設只篩選目前資料夾。勾選「含子資料夾」並輸入文字後，會搜尋目前資料夾及所有子資料夾的檔名，每筆結果下方顯示所在位置。不分大小寫，只比對檔名，不搜尋檔案內容。
- **分頁**：新分頁從目前位置開始，以詳細資料顯示，之後各自保留檢視、路徑、歷史、排序、搜尋、選取與捲動位置。分頁較多時以滾輪捲動。關閉程式後不保留。

## 開啟檔案

雙擊檔案、按 Enter 或從右鍵選單選擇「開啟」，會交給 Windows 的預設程式開啟；單擊只選取。按住 Enter 不放只算一次。

- **先詢問的類型**：依副檔名辨識常見的應用程式、腳本、安裝程式、捷徑（`.lnk`、`.url`）與系統設定檔，再加上 Windows 列為有風險的副檔名。兩者都未涵蓋的類型不會詢問。詢問時，畫面顯示完整名稱、位置與類型，看不見或會改變文字方向的字元以代碼表示。預設停在「取消」，每次同意只開啟一次。
- **詢問失效**：重新整理、排序、篩選，或切換、關閉分頁時，尚未交給 Windows 的開啟會取消。同意後會再次比對檔案的識別碼、大小與時間，有變動就不開啟；如果檔案在原處被改寫，而這些資訊都沒有改變，則無法察覺。
- **Windows 的提示**：SmartScreen 或系統管理員權限等提示仍由 Windows 顯示，FolderHelm 不會略過。
- **只在一般瀏覽提供**：`--demo-100k`、`--measure` 與 `--probe` 都不會開啟檔案。

## 檢查更新

安裝版啟動時在背景檢查 GitHub 最新正式版。通知顯示目前版本、新版及該版更新內容。可以立即更新、下次啟動再提醒，或略過這一版。進入「設定」按「檢查更新」可以重新查看略過的版本。跨版直接下載最新完整套件。略過的版本存於 `%LOCALAPPDATA%\FolderHelm.Settings`，與安裝目錄分開。

更新清單使用 Ed25519 簽章。下載後檢查 SHA-256、套件識別及版本，再交給 Velopack 等待程式結束、套用並重啟。重啟時核對實際版本並顯示更新結果。寫入中斷時可以重試。啟動時由 SDK 清理舊套件，保留當前版本，FolderHelm 亦會移除本身已停止使用的暫存檔。自行編譯的獨立執行檔不支援自動安裝。安裝檔尚無 Windows Authenticode 簽章，Windows 可能顯示警告。

## 已知限制


- 右鍵選單只提供內建命令，不含第三方選單、內容視窗、多選或複製檔案、移動、改名、刪除等檔案操作。目前不能選擇用其他程式開啟。
- 圖片預覽沿用縮圖的格式與讀取限制，略過示範資料與連結。無法讀取或空間不足時會略過預覽，不另行提示。全程式一次只讀取一張預覽，等候時只保留最新請求，預覽不寫入磁碟。
- 複製路徑或名稱只複製文字。文字無法完整轉成 Unicode 時會提示並保留原剪貼簿。示範資料沒有實際路徑，無法複製路徑或在檔案總管中顯示。
- 不開啟連結（符號連結）檔案，以及名稱或上層資料夾以句點、空白結尾，或使用 `CON`、`NUL` 等裝置名稱的檔案，因為 Windows 可能把它們當成另一個檔案。這些項目仍可瀏覽。
- 完整路徑達 260 個 UTF-16 碼元時，不開啟檔案，也不交給檔案總管定位。仍可複製路徑。
- 只依副檔名判斷是否詢問，不檢查內容，也不檢查捷徑的目標。Office 巨集等文件內的程式，由開啟它的程式把關。
- 交給 Windows 之後，FolderHelm 無法控制預設程式如何處理檔案；最後一次核對與實際開啟之間仍有極短的空檔。
- 只瀏覽本機磁碟。網路共用、已對應的網路磁碟與 `subst` 磁碟一律拒絕。
- 路徑中任何一層是連結或掛接點（符號連結、目錄連接點、掛接到資料夾的磁碟區）就不開啟，即使目標在本機也一樣，因為不連線無法確認去向。連結仍會列在清單中。
- 搜尋子資料夾時不進入連結與掛接點，連結本身仍會列出。無法讀取的位置會略過，並在下方顯示數量。
- 搜尋每次都重新讀取磁碟，沒有索引；範圍很大時需要等候，可隨時清除文字或離開來中止。
- 最後一個分頁不能關閉。
- 視窗寬度在 800 以下時隱藏左側導覽，仍可用路徑列前往其他位置。
- 雲端同步資料夾視為本機資料夾；瀏覽時，同步軟體可能自行連線。
- 篩選後，被隱藏的項目會取消選取，清除篩選也不會恢復。
- 名稱依字元碼與數字大小排序，中文順序與檔案總管不同。
- 隱藏項目以較淡的文字顯示，沒有隱藏選項。
- 資料夾內容變動時不會自動更新，請按 F5。
- 鎖定的 GPUI 在 Windows 上沒有實作把檔案拖出視窗；拖入時一律回報「複製」，也不提供系統傳來的按鍵狀態。
- 視窗不在前景時，GPUI 會把畫面更新限制在每秒 30 幀。

## 平台探測

探測視窗的改名只改記憶體，拖入只記錄名稱，拖出只允許複製。資料夾須在本機、路徑不經過連結，且含 `.folderhelm-probe` 標記檔與 `probe-sample.txt`，拖出區才會出現；每次拖出前會重新檢查。

```powershell
New-Item -ItemType Directory -Force target\probe | Out-Null; Set-Content target\probe\.folderhelm-probe ''; Set-Content target\probe\probe-sample.txt 'sample'; target\debug\folderhelm.exe --probe target\probe
```

需要人工確認的項目：

1. **注音**：在改名欄以注音輸入「ㄒㄧㄤ」再選字。組字文字應有底線、候選窗貼近游標；選字用的 Enter 不應送出改名。
2. **由檔案總管拖入**：把 `probe-sample.txt` 拖到左側區塊，分別不按鍵、按 Ctrl、按 Shift，查看紀錄中的意圖。
3. **拖出到檔案總管**：由右側區塊拖到 `target\probe` 內新建的空資料夾。應出現副本，原檔仍在。
4. **跨螢幕**：用滑鼠把視窗拖到縮放比例不同的螢幕，文字應清晰且大小合理。
5. **助讀器**：開啟朗讀程式，在清單中按 ↑ ↓，應讀出名稱、類型與選取狀態。

## 安裝套件

在乾淨的 Windows x64 工作目錄以 Windows PowerShell 5.1 執行 `./packaging/windows/pack.ps1`。需要 .NET 8、Node.js 22 和上列建置環境。腳本先確認 `Cargo.toml` 與 `Cargo.lock` 的版號一致、圖示資源齊全，再核對 vpk 1.2.161 的雜湊，以 +crt-static 建置，並透過 Visual Studio 的 dumpbin 檢查主程式有無動態 CRT 相依，輸出至 `target/vp-release`，不執行安裝。以 `node --test packaging/windows/vp-release.test.mjs` 離線測試傳遞及簽章流程。

程式圖示的原稿是 `assets/icon` 的 `folderhelm.svg`，24 像素以下使用簡化的 `small.svg`；`FolderHelm.ico` 含 16 至 256 像素共 17 種尺寸。`build.rs` 以 Windows SDK 的 `rc.exe` 編進執行檔，安裝程式使用同一個檔案。核對執行檔與視窗實際使用的圖示：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\test-icon.ps1 -Path target\release\folderhelm.exe -Window target\release\folderhelm.exe
```

## 發行

1. 更新版本、鎖檔、CHANGELOG.md 及 packaging/windows/notes.md。後者同時用於 GitHub 與更新清單。
2. main 上的 verify 與手動啟動的 velopack-acceptance 必須在同一提交通過。隔離測試限定 GitHub 的 Windows 執行機，以標準使用者測試安裝、升級、重啟、清理及解除安裝，使用獨立套件 ID 與測試金鑰。
3. 推送對應版本標籤。release 工作流程分開建置、簽章和建立草稿，以加密成品跨工作傳遞。核對草稿的 Setup、完整 nupkg、releases.win.json 與其 .sig 後再公開。舊 MSI 工具不參與發行。

若發行工作中斷，先檢查同標籤的草稿及附件。完整草稿可核對原建置記錄，若草稿不完整，先由維護者確認如何處理。因加密內容綁定執行次數，請使用「重新執行所有工作」重新建置，單獨重跑失敗工作無法重用前次成品。
