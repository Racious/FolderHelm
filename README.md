# FolderHelm

Windows 檔案總管技術原型，v0.1.0。以 Rust 與上游 GPUI 製作，**只讀取、不更動任何檔案**。

## 環境

| 項目 | 版本 |
|---|---|
| 作業系統 | Windows 10／11 x64（實測機為 Windows 11 Pro 10.0.26300） |
| Rust | stable-x86_64-pc-windows-msvc，rustc／cargo 1.95.0 |
| 建置工具 | Visual Studio C++ Build Tools 與 Windows SDK |
| GPUI | zed-industries/zed `b962c0ab00b3d368503d8cd4000a6de2895b535c`（v1.15.1） |

GPUI 固定在上述官方 commit，未使用第三方 fork。crates.io 的 `gpui 0.3.0` 用到 1.95.0 尚未穩定的 `trim_prefix_suffix`，無法以本專案指定的工具鏈編譯；上游 v1.16.1 也已改用 1.97.1，因此取工具鏈標示為 1.95.0 的 v1.15.1。

GPUI 本身為 Apache-2.0，但這個 commit 的相依含 GPL-3.0-or-later 的 `zlog`、`ztracing`、`ztracing_macro`。**對外散布執行檔前必須先處理授權問題**；升級工具鏈並改用 `gpui 0.3.0` 是可行方向。

## 建置與測試

```powershell
cargo build --locked
```

```powershell
cargo test --locked
```

首次建置會下載 zed 原始碼庫，需要數分鐘。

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

## 程式結構

`enumerate.rs`（背景列舉）、`listing.rs`（清單狀態）、`entry.rs` 與 `paths.rs` 不依賴 GPUI；畫面在 `src/ui/`。文字輸入元件改寫自 GPUI 官方範例（Apache-2.0）。
