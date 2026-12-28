# FolderHelm

FolderHelm 是以 Rust 和 GPUI 製作的 Windows 唯讀檔案瀏覽器。首次使用請至 [GitHub Releases](https://github.com/Racious/FolderHelm/releases/latest) 下載並執行 `FolderHelm-win-Setup.exe`。0.1.0 原型需手動安裝一次。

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
| ↑ ↓ PageUp PageDown Home End | 移動選取 |
| Enter | 進入選取的資料夾 |
| Alt+← 或 Backspace、Alt+→、Alt+↑ | 上一頁、下一頁、上一層 |
| Ctrl+L 或 Alt+D | 編輯路徑 |
| Ctrl+F | 篩選目前資料夾；Esc 清除 |
| F5 | 重新整理 |
| Ctrl+, | 開啟設定 |

## 檢查更新

安裝版啟動時在背景檢查 GitHub 最新正式版。通知顯示目前版本、新版及該版更新內容。可以立即更新、下次啟動再提醒，或略過這一版。進入「設定」按「檢查更新」可以重新查看略過的版本。跨版直接下載最新完整套件。略過的版本存於 `%LOCALAPPDATA%\FolderHelm.Settings`，與安裝目錄分開。

更新清單使用 Ed25519 簽章。下載後檢查 SHA-256、套件識別及版本，再交給 Velopack 等待程式結束、套用並重啟。重啟時核對實際版本並顯示更新結果。寫入中斷時可以重試。啟動時由 SDK 清理舊套件，保留當前版本，FolderHelm 亦會移除本身已停止使用的暫存檔。自行編譯的獨立執行檔不支援自動安裝。安裝檔尚無 Windows Authenticode 簽章，Windows 可能顯示警告。

## 已知限制


- 不開啟檔案，也沒有複製、移動、改名、刪除、分頁、預覽或右鍵選單。
- 只瀏覽本機磁碟。網路共用、已對應的網路磁碟與 `subst` 磁碟一律拒絕。
- 路徑中任何一層是連結或掛接點（符號連結、目錄連接點、掛接到資料夾的磁碟區）就不開啟，即使目標在本機也一樣，因為不連線無法確認去向。連結仍會列在清單中。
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

在乾淨的 Windows x64 工作目錄以 Windows PowerShell 5.1 執行 `./packaging/windows/pack.ps1`。需要 .NET 8、Node.js 22 和上列建置環境。腳本核對 vpk 1.2.161 的雜湊，以 +crt-static 建置，並透過 Visual Studio 的 dumpbin 檢查主程式有無動態 CRT 相依，輸出至 `target/vp-release`，不執行安裝。以 `node --test packaging/windows/vp-release.test.mjs` 離線測試傳遞及簽章流程。

## 發行

1. 更新版本、鎖檔、CHANGELOG.md 及 packaging/windows/notes.md。後者同時用於 GitHub 與更新清單。
2. main 上的 verify 與手動啟動的 velopack-acceptance 必須在同一提交通過。隔離測試限定 GitHub 的 Windows 執行機，以標準使用者測試安裝、升級、重啟、清理及解除安裝，使用獨立套件 ID 與測試金鑰。
3. 推送對應版本標籤。release 工作流程分開建置、簽章和建立草稿，以加密成品跨工作傳遞。核對草稿的 Setup、完整 nupkg、releases.win.json 與其 .sig 後再公開。舊 MSI 工具不參與發行。

若發行工作中斷，先檢查同標籤的草稿及附件。完整草稿可核對原建置記錄，若草稿不完整，先由維護者確認如何處理。因加密內容綁定執行次數，請使用「重新執行所有工作」重新建置，單獨重跑失敗工作無法重用前次成品。
