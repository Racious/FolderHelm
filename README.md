# FolderHelm

Windows 檔案總管技術原型，v0.1.0。以 Rust 與上游 GPUI 製作，**只讀取、不更動你瀏覽的檔案**。唯一會寫入的是自己的更新偏好，見「檢查更新」。

## 環境

| 項目 | 版本 |
|---|---|
| 作業系統 | Windows 10／11 x64（實測機為 Windows 11 Pro 10.0.26300） |
| Rust | stable-x86_64-pc-windows-msvc，rustc／cargo 1.95.0 |
| 建置工具 | Visual Studio C++ Build Tools 與 Windows SDK |
| GPUI | zed-industries/zed `ac5af8b9e1ea3f7922fbabefe409c05b8766135c`（2026-09-01 的 main） |

GPUI 固定在上述官方 commit，未使用第三方 fork。這是上游把 `zlog`、`ztracing`、`ztracing_macro` 由 GPL-3.0-or-later 改為 Apache-2.0 的合併（[zed#63573](https://github.com/zed-industries/zed/pull/63573)）；較早的版本會帶入 GPL 相依，**不要往回移**。上游在這個 commit 標示的工具鏈是 1.97.1，本專案實測可用 1.95.0 編譯，但上游不保證；crates.io 的 `gpui 0.3.0` 用到 1.95.0 尚未穩定的功能，須先升級工具鏈。

依目前鎖定的版本盤點，相依中沒有 GPL 套件。授權與散布前的待辦見「授權」。

## 授權

| 範圍 | 授權 |
|---|---|
| FolderHelm 自己的原始碼 | [MIT](LICENSE)，Copyright (c) 2026 Racious |
| `src/ui/text_input.rs` | 改寫自 GPUI 官方範例 `crates/gpui/examples/input.rs`，該檔沿用 **Apache-2.0**，檔首註明來源與改動 |
| GPUI、其他相依套件、Rust 標準程式庫與 Microsoft C 執行階段 | 各自的授權，**不因本專案採用 MIT 而改變**，見 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) |

兩份文件的全文都編譯進執行檔，在「設定」按「授權資訊」即可離線閱讀，因此單獨散布執行檔或安裝套件時也會一併附上。

**對外散布執行檔前仍有待裁決事項**，列在第三方聲明的「發行前仍待裁決」。整理聲明不代表已完成法律審核，發行流程的「授權與第三方聲明」也尚未核准。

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

一般瀏覽時，視窗出現後會在背景檢查一次有沒有新的正式版；沒有新版或連不上時不會打擾。也可以從工具列右端的「設定」手動檢查，並看到檢查結果；同一個視窗也能離線閱讀授權全文。`--demo-100k`、`--measure`、`--probe` 不檢查更新。

有新版時會出現更新視窗，列出目前版本、最新版本與更新內容：

| 選項 | 效果 |
|---|---|
| 前往下載 | 用瀏覽器開啟[官方發行頁](https://github.com/Racious/FolderHelm/releases/latest)。下載後須自行取代舊檔 |
| 立即更新 | 只在能自動更新時出現，取代「前往下載」，見「自動更新」。**目前不會出現** |
| 下次啟動再提醒 | 關閉視窗；若先前略過這一版，會恢復提醒 |
| 不再提醒此版本 | 啟動時不再提示這一版，更新的版本仍會提示；手動檢查不受影響 |
| 關閉視窗或 Esc | 只關閉，不記住任何選擇 |

- 只向 `api.github.com` 查詢公開的發行資料，不需登入，也不傳送資料夾路徑或檔名。連線使用系統的憑證驗證與代理伺服器設定。
- 選擇「不再提醒此版本」後，會在 `%LOCALAPPDATA%\FolderHelm\update.json` 記下該版本號。刪除這個檔案即可恢復提醒。

### 自動更新

介面與流程已完成，並以替身測試；**正式公鑰已內建，但真實的下載、安裝與發布還沒驗證過，因此更新仍然關閉，目前一律只能前往發行頁手動下載**。

三項條件都成立，更新視窗才會出現「立即更新」：核實為安裝版、更新已開放且內建的公鑰可用、已確認沒有其他更新正在進行。按下之前不會下載任何檔案。

1. 按下後依序下載、驗證並準備安裝。更新視窗與設定視窗顯示同一份進度，關閉它們不會停止更新。
2. 準備完成前都可以按「取消更新」。取消要等目前的連線或驗證步驟返回才生效，之後刪除這次下載的檔案。
3. 準備完成後，程式自動關閉並開始安裝，這時就不能再取消。若更新視窗已關閉，會先重新顯示並等 10 秒，期間仍可取消。
4. 安裝結束後重新開啟，並顯示一次結果。只有核對到新版才會顯示「更新完成」；取消、失敗、需要重新開機或結果不明，都會分別說明，並列出留下的暫存檔。正常更新也會留下一個，因為執行中的交接程式不能刪除自己。

- 失敗時不會安裝，視窗會說明原因並提供「重試」。刪不掉的暫存檔會列出位置，並留在原處；目前不會自動清理，見「殘留清理」。
- 更新途中關閉主視窗等同取消；程式會在背景清理完才結束。若已開始安裝，則照常進行。
- 啟動時若更新正在進行，程式會直接結束，不開啟視窗，讓安裝程式能取代執行檔。安裝完成後會自動重新開啟。
- 啟動時的確認若超過 8 秒，會先顯示等待視窗，有結果才開啟主視窗；關閉等待視窗就會結束程式。
- 只能安裝最近一次檢查確認的新版。正在檢查、檢查失敗或該版已撤回時，都要重新檢查成功才能更新。
- 無法確認更新狀態時仍可瀏覽，但不能自動更新；可在說明視窗或設定中重新確認。
- 免安裝版不讀取安裝版的更新結果。

## 已知限制

- 目前只提供免安裝版（安裝套件仍待驗收，見「安裝套件」），程式不會自行下載、安裝或清理舊版。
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

## 更新驗證協定

為日後的安裝版準備。驗證（`src/update/verify.rs`）、下載（`src/update/download.rs`）與安裝交接（`src/update/install.rs`）已由 `src/update/integration.rs` 接到畫面，並可離線測試。**更新尚未開放，因此目前一定會在連線前停止**，不會下載或安裝。

正式公鑰存在 `src/update/verify/production-public-key.hex`，隨程式編譯。是否使用它由 `src/update/download.rs` 的 `ENABLED` 決定，目前固定為 `false`，不能由參數、檔案、環境變數或設定更改。完成隔離實裝驗收前不可開啟。

每次發行附三個檔案，以 v0.1.1 為例：

| 檔案 | 內容 |
|---|---|
| `FolderHelm-0.1.1-x64.msi` | 安裝套件 |
| `FolderHelm-update.json` | 更新清單，UTF-8、不含 BOM，最多 16 KiB |
| `FolderHelm-update.json.sig` | 對更新清單完整原始位元組的 Ed25519 簽章，固定 64 位元組 |

更新清單必須恰好有下列欄位，多、缺、重複都會拒絕：

| 欄位 | 值 |
|---|---|
| `schema` | 數字 `1` |
| `product` | `"FolderHelm"` |
| `target` | `"windows-x86_64"` |
| `version` | `"0.1.1"`，三段數字，上限 255.255.65535 |
| `asset` | `"FolderHelm-0.1.1-x64.msi"`，由版本決定，不接受路徑或網址 |
| `size` | 套件位元組數，1 到 536870912 的整數 |
| `sha256` | 套件的 SHA-256，64 個小寫十六進位字元 |

1. 先以程式內建的可信公鑰驗證簽章，通過後才解讀內容。公鑰不得取自下載資料、使用者設定、環境變數或命令列。
2. 版本必須等於使用者選擇的版本，且比目前版本新。
3. 套件邊讀邊驗，長度與 SHA-256 都相符才算通過。
4. 通過只代表**這次讀到的內容**正確。從驗證到安裝結束，檔案必須一直鎖住，禁止其他程式寫入或替換；不能放開後再依檔名重新開啟。

簽署後不可再改動清單的任何位元組，包括換行與空白。

### 簽署更新清單

需要 Node.js 22，不需其他套件。這是更新清單的簽章，不是 Windows 的程式碼簽章；安裝套件仍未簽署。

```powershell
node packaging\windows\sign-update.mjs --tag v0.1.1 --package target\packaging\FolderHelm-0.1.1-x64.msi --payload target\x86_64-pc-windows-msvc\release\folderhelm.exe --size <位元組數> --sha256 <SHA-256> --out target\release-v0.1.1
```

- **私鑰**只從環境變數 `FOLDERHELM_UPDATE_ED25519_PKCS8_B64` 取得，格式是 Ed25519 的 PKCS#8 DER，以標準 Base64 編碼且沒有換行。它必須與內建公鑰成對。正式簽署只在 GitHub 的 `folderhelm-release` 環境進行（見「發行」），私鑰不可放進命令列、檔案、測試或紀錄。
- `--size` 與 `--sha256` 填入打包時 `build.ps1` 顯示的 MSI 數值，用來確認中途沒有換檔。
- MSI 與執行檔會先鎖住並通過 `verify.ps1` 的檢查，才簽署讀到的同一份內容。
- 輸出資料夾必須還不存在，成功時恰好是上述三個檔案，並已重新核對。失敗時不留下輸出；程序若被強制結束，旁邊可能留下名稱多一段亂碼的資料夾，不可使用。
- 工具不連線，也不發布。以程式內建公鑰核對一組檔案：

```powershell
node packaging\windows\verify-update.mjs --tag v0.1.1 --folder target\release-v0.1.1
```

測試只用臨時金鑰，不會接觸正式私鑰：

```powershell
node packaging\windows\test-sign-update.mjs
```

`cargo test` 也會執行 `node`，由 Rust 直接驗證簽署工具當場產生的檔案。

### 自動驗證

`.github/workflows/verify.yml` 在推送到 `main`、提出合併請求或手動啟動時執行。它只有讀取原始碼的權限，不使用密鑰或 `folderhelm-release` 環境，不上傳成品，也不發布或安裝。

| 範圍 | 狀態 |
|---|---|
| 本機 | 格式、建置、測試、打包、指紋與簽署測試都可執行 |
| GitHub | 執行相同的檢查；**尚未實際執行過** |
| 手動啟動 | 隔離環境的安裝、升級與失敗回復，以及更新交接與清理，見「實裝驗收流程」；**尚未執行過** |
| 推送正式 tag | 打包、簽署與建立草稿，見「發行」；**尚未執行過** |

GitHub 的 Windows 執行機預設以系統管理員執行，**不能代替一般使用者的安裝驗收**，見「隔離驗收清單」。

### 下載與暫存

`update::download::download` 只收使用者選定的版本、取消旗標與進度回呼。公鑰、網址與存放位置都固定在程式內，不能由設定、環境變數或命令列更改；只有辨識為安裝版時才會執行。

- **來源**：只從 `github.com/Racious/FolderHelm/releases/download/v<版本>/` 取得上述三個檔案，不使用 `latest`，也不採用說明文字中的連結。
- **轉址**：每個檔案最多 3 次，只接受 `https://release-assets.githubusercontent.com/github-production-release-asset/` 之下的位置。GitHub 若更換附件主機，下載會停止，須更新程式。
- **順序**：公鑰與版本、安裝狀態、清單與簽章依序通過後，才開始下載套件。
- **上限**：清單 16 KiB、簽章 64 位元組、套件為清單記載的大小，都以實際收到的內容計算。每個網路階段最多約 15 秒，清單與簽章合計 60 秒，下載套件 30 分鐘。逾時後才收到的內容或結尾一律不採用。
- **取消與逾時**：無法打斷進行中的等待，在等待結束後才生效，因此會晚於按下取消或到期的時間。讀取內容約 15 秒內；建立連線包含查詢名稱、連線、送出與等待回應，每個階段各有上限，時間可能更長。重驗整個檔案時也要等驗完。
- **存放**：`%LOCALAPPDATA%\FolderHelm\updates`，每次使用隨機檔名建立新檔，不覆寫既有檔案。路徑中有連結或掛接點就停止。
- **交接**：寫完後改以唯讀鎖定，從頭重驗整個檔案才交出 `ReadyPackage`。持有期間其他程式只能讀取，不能寫入、改名或刪除；**必須持有到安裝程式使用完畢**。
- **失敗**：刪除這次建立的檔案；無法刪除時回報位置，不清理其他檔案。

由一般權限執行的其他惡意程式，本來就能更動同一位使用者的檔案與程式；鎖定只確保驗證過的內容就是安裝程式讀到的內容。

### 安裝交接

主程式必須先結束，安裝程式才能取代執行檔，因此由執行檔的副本接手：

1. 主程式重新核對簽章、版本、安裝狀態與 MSI 內容，並確認沒有其他 FolderHelm 正在執行。
2. 主程式在 `updates` 資料夾建立執行檔副本，比對後啟動，再經匿名管線交出清單與檔案控制代碼。
3. 交接程序從頭重驗一次，另開自己的鎖，然後回報就緒。在這之前的任何失敗，主程式都照常執行。
4. 主程式送出開始並結束。60 秒內沒有結束就不安裝，到期後才結束也一樣。
5. 交接程序再次確認原版未變，執行一次 `msiexec.exe /i "<套件>" /passive /norestart MSIRESTARTMANAGERCONTROL=Disable`。
6. 核對登記、版本與執行檔內容，寫下結果，刪除套件，重開核實過的程式。

- 交接入口是固定參數 `--update-handoff`，任何人都能執行，但不授予權限：內容只來自管線，仍須通過程式內建公鑰的驗證。
- 不提權、不重新開機、不重試，也不關閉其他 FolderHelm。無法得知安裝程式是否結束時會一直等待，不放開套件。
- 結束代碼 0 但核對不到新版，不算成功。3010（需要重新開機）只在核對到新版時重開程式，1641（已開始重新開機）不重開。
- 最後一次檢查之後才開啟的 FolderHelm 擋不住，可能使這次安裝失敗；程式會如實回報，不會關閉它。安裝版啟動時會先查 `status`，`InProgress` 就直接結束。
- 安裝失敗時，只有原版的登記與 SHA-256 都和更新前相同才重開原版，否則不啟動任何程式。
- 結果寫在 `updates\install-result.json`，只供顯示。讀寫時互斥，同時查詢也只有一方會取得。執行檔副本無法刪除自己，連同刪不掉的套件列在結果中並留下。目前不會自動清理；日後啟用時，更新成功後的副本須由新版內建的指紋證明才能清理，見「殘留清理」。

畫面依下列約定使用，都不在 UI 執行緒呼叫：

| 呼叫 | 意義 |
|---|---|
| `begin` | 準備交接。失敗時退回套件，可以重試或刪除 |
| `Handoff::cancel` | 使用者改變主意，退回套件 |
| `Handoff::commit` | 開始。成功後必須立刻結束程式，並持有傳回值到結束 |
| `Committed::reclaim` | 程式沒能結束，交接程序放棄後取回套件 |
| `status` | 啟動時查詢。`InProgress` 時不可再次更新；`Finished` 或 `Idle` 才解除進行中狀態，每個結果只會取得一次。查詢失敗代表暫時無法確認，不可當成沒有更新 |

### 殘留清理

**正式版目前關閉**：流程已接到啟動之後，但開關 `ENABLED`（`src/update/cleanup/startup.rs`）固定為 `false`，更新留下的檔案仍會保留。這個開關與更新本身的開關各自獨立，開放更新不會啟用清理，也不能由參數、環境變數或設定更改。

**保留證據**：下載完成的套件與交接程式的副本，在建立時各留一筆紀錄，存在 `%LOCALAPPDATA%\FolderHelm\update-records`，檔案刪除時一併回收。寫不進去時檔案只會留下，不影響更新。

清理開關不影響紀錄：開放更新後，每次更新都會寫入紀錄，即使清理仍然關閉。目前無法下載更新，因此也不會產生紀錄。

**紀錄的名額**：最多 64 筆、每筆 64 KiB，不認得的檔案也占名額。額滿時只刪除下列紀錄，直到空出一個名額，而且絕不刪除紀錄所指的檔案：

1. 先是檔案已不存在的紀錄。
2. 再來是比目前安裝版舊的副本，從最舊的版本開始。紀錄是清理副本的必要證據，所以平時留著；讓出後，那個副本就一直保留。

套件、同版或較新的副本、損壞的紀錄與不認得的檔案都不會讓出。名額若全被它們占滿，或無法確認暫存位置、其他程式正在使用紀錄超過半秒，新的檔案就沒有紀錄，之後也無法清理。

紀錄以目前使用者的 DPAPI 保護，能發現損壞、截斷、搬用與其他帳戶的改寫。但同一個帳戶執行的程式也能寫出有效的紀錄，因此紀錄本身不能作為刪除的依據，每次都要重新驗證來源：

| 檔案 | 如何證明 | 能否清理 |
|---|---|---|
| 完整套件 | 以內建公鑰重新驗證當時的清單與選擇的版本，檔名、長度與內容都須相符 | 能，更新前後的版本都可以 |
| 交接程式的副本 | 內容與目前已核實的安裝版相同 | 只有更新失敗或取消、仍是同一版時才能 |
| 更新成功後留下的舊版副本 | 紀錄的版本比目前安裝版舊，而且版本、長度與 SHA-256 都和程式內建的正式發行指紋相同 | 能；沒有指紋、指紋互相矛盾或任何一項不符都保留 |
| 比目前安裝版新的副本 | 無法證明 | 不能，一律保留 |
| 下載中斷的草稿、`install-result.json.*.tmp`、沒能留下紀錄的檔案 | 沒有紀錄 | 不能，一律保留 |
| 鎖、更新結果、偏好與任何其他檔案 | 不是清理對象 | 永遠保留 |

重新驗證只用來刪除檔案，不能用來安裝或降版。

內建的指紋在 `src/update/cleanup/history.rs`，隨程式編譯，執行時不讀取外部資料。**目前是空的，因為還沒有發布過安裝版**，所以任何舊版副本都還無法證明。新增方式見「舊版指紋」。

**刪除條件**：除了上述證明，還須全部符合下列條件，任何不確定都保留。

- 檔案身分、建立時間、長度與 SHA-256 都和建立時相同。
- 位於 `updates` 直屬、只有一個名稱的一般檔案。資料夾、連結與其他重解析點都不處理。
- 建立、寫入、讀取、變更時間中最晚的一個，距今超過 24 小時；剛好 24 小時也保留。
- 沒有任何程式開著它，也沒有更新或領取結果正在進行。

核對與刪除使用同一個獨占的控制代碼，期間檔案不能被改寫、改名或換掉。更新用的鎖只在開始時與刪除時各短暫取得一次，不等待，也不讓查詢結果的程式誤以為更新正在進行。一個檔案失敗不影響其他檔案，也可以重複執行。

**執行時機**：啟動時先領取上一次的結果，確認是可以自動更新的安裝版，而且沒有更新正在進行。主視窗開啟後才在背景清理，每次執行最多一次。開始下載更新時，清理會盡快停止；程式結束時不等待它。免安裝版、交接程式、更新尚未開放或安裝狀態不明時都不清理，也不會為了清理建立資料夾。清理結束時，一併回收檔案已不存在的紀錄；整個 `updates` 都不在時也一樣。

結果分別列出已刪除、保留與失敗的檔案，以及已刪除檔案的邏輯位元組；這不等於磁碟實際增加的可用空間。目前沒有顯示在畫面上。

啟用之前還需要：

1. 在可還原的虛擬機，驗收真正的升級、失敗回復與下次啟動的清理。
2. 每次發布後，把正式安裝版的指紋加入下一版，並驗收舊版副本確實能清理。
3. 決定是否在畫面上顯示結果。

## 安裝套件

把目前版本打包成 `target\packaging\FolderHelm-<版本>-x64.msi`：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\build.ps1
```

只使用 Windows 內建的 Windows Installer 資料庫 API 與 `makecab`，不需另裝工具，也不會安裝套件。版本取自 `Cargo.toml`；執行檔重新建置並靜態連結 C 執行階段，不需另裝 Visual C++ 可轉散發套件。打包一開始就移除同版舊成品，失敗時不會留下可用的檔案。

**這個套件尚未實際安裝過，也未簽署，請勿發布或在日常電腦安裝**；須先完成下方的隔離驗收，並處理「授權」一節的待裁決事項。

| 項目 | 內容 |
|---|---|
| 安裝對象 | 只給目前的使用者，不需系統管理員權限；指定 `ALLUSERS` 會拒絕安裝 |
| 位置 | `%LOCALAPPDATA%\Programs\FolderHelm`，不能更改 |
| 其他變更 | 開始功能表捷徑、「已安裝的應用程式」項目，以及記錄捷徑用的 `HKCU\Software\FolderHelm\Installer` |
| 不會變更 | 預設檔案總管、右鍵選單、開機啟動與服務；解除安裝後保留 `%LOCALAPPDATA%\FolderHelm` 的偏好 |

版本規則：

- `UpgradeCode` 與元件代碼發行後永遠不變；`ProductCode` 由版本算出，不同版必定不同。
- 安裝新版會先移除舊版再放入新檔。兩者在同一次交易內，設計上失敗時會復原舊版。
- 已有較新版或同版時拒絕安裝。
- 同版重新打包會沿用 `ProductCode`、改用新的 `PackageCode`，不能覆蓋安裝；**已發布的版本若要修改，必須提高版號**。

唯讀檢查成品，以及用無害的文字檔測試打包規則：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\verify.ps1 -Path target\packaging\FolderHelm-0.1.0-x64.msi -Version 0.1.0 -Payload target\x86_64-pc-windows-msvc\release\folderhelm.exe -ShowTables
```

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\test.ps1
```

程式以 `update::installed::identify` 辨識自己是不是安裝版：Windows Installer 對目前使用者的登記、這一版專屬的 `ProductCode`、版本、主程式元件與執行中的檔案必須全部一致，否則一律視為免安裝版。

### 舊版指紋

交接程式是當時安裝版執行檔的完整副本。新版要清理它，就必須內建那一版的指紋。打包成功後，`build.ps1` 會顯示候選指紋，也可以單獨執行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\assistant-fingerprint.ps1 -Path target\packaging\FolderHelm-0.1.0-x64.msi -Version 0.1.0 -Payload target\x86_64-pc-windows-msvc\release\folderhelm.exe
```

它先鎖住 MSI 與執行檔，通過 `verify.ps1` 的檢查後，才從同一個執行檔取值；檢查未通過就沒有指紋。結果只是候選，不會寫入任何清單。`PackageSHA256` 是 MSI 本身的雜湊，只用來核對來源，**不可填入指紋**。

每次發布後，由發布方依序處理：

1. 保留打包時的執行檔。重新建置的內容可能不同，不能代替。
2. 從發行頁下載正式的 MSI，用它和保留的執行檔再執行一次上面的指令，確認 `PackageSHA256` 與已發布更新清單中的 `sha256` 相同。
3. 由另一人核對版本、長度與 SHA-256。準備下一版時，**先提高 `Cargo.toml` 的版號**，再把 `Release::new(Version::new(主, 次, 修), 長度, "SHA-256")` 加到 `RELEASES` 的最後。
4. 執行 `cargo test --locked history`。測試會檢查由舊到新、沒有重複，而且都比這一版舊。

使用者可能跳過幾版才更新，所以已加入的項目要一直保留，不可刪改。每次打包新版前，先確認所有已發布的安裝版都在清單中。漏掉的版本只會讓那一版的副本留下，不影響更新。

測試候選指紋：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\test-assistant-fingerprint.ps1
```

### 隔離驗收清單

以下都還沒做過，須在可還原的環境以一般使用者執行，並用 `msiexec /l*v` 留下紀錄。`verify.yml` 通過不算完成這些項目，因為它以系統管理員執行。

1. 以 Windows SDK 的 MsiVal2 執行完整 ICE 檢查。主程式以檔案作為 `LocalAppData` 元件的識別依據，預期會出現 ICE38、ICE64、ICE91，另因 `REINSTALLMODE` 出現 ICE40；其他項目須逐一說明。
2. 在沒有 Visual C++ 可轉散發套件的系統安裝：不應要求提高權限；捷徑、版本與位置正確，程式能啟動並辨識為安裝版。
3. 複製安裝後的執行檔到桌面執行，應辨識為免安裝版。
4. 升級到較新版：只剩一筆安裝紀錄，執行檔雜湊等於新版。分別測試程式執行中，以及舊執行檔修改時間晚於建立時間的情況。
5. 安裝較舊版、同版與指定 `ALLUSERS=1`，都應拒絕，且原安裝不變。
6. 升級途中取消或讓寫入失敗，舊版應完整復原並能啟動。
7. 解除安裝：程式、捷徑與安裝紀錄都移除，更新偏好與使用者檔案保留。
8. 以測試金鑰建置的程式走完整的安裝交接。安裝程式須能讀取鎖住的套件，並由紀錄確認 `MSIRESTARTMANAGERCONTROL` 可由命令列設定；完成後只重開一次新版。
9. 交接時分別取消安裝、讓安裝失敗、同時執行另一個安裝，以及再開一個 FolderHelm：結果應分別是取消、失敗、忙碌與未開始，並重開原版。
10. 交接時讓系統要求重新開機，程式不應自行重新開機；安裝途中登出或結束交接程序，下次查詢結果應為不明。

### 實裝驗收流程

`.github/workflows/installer-acceptance.yml` 在 GitHub 的一次性執行機上，建立臨時的標準使用者，實際安裝、升級與解除安裝測試包。它分成兩個工作：`windows` 驗收安裝程式本身，通過後 `handoff` 才在另一部執行機驗收程式自己的更新，見「更新交接驗收」。**已建立並離線模擬，尚未在 GitHub 執行過，因此上面的清單仍全部待驗。**

提交並推送到 `main` 後，由儲存庫擁有者在 GitHub 的 Actions 頁面選擇 `installer-acceptance`，按「Run workflow」啟動。它沒有輸入、不使用密鑰、不上傳成品，也不發布。腳本在其他環境會直接拒絕，**不要設法在自己的電腦執行**。

`windows` 執行後可以涵蓋的部分：

| 清單 | 涵蓋 | 不涵蓋，仍待驗 |
|---|---|---|
| 2 | 標準使用者安裝，版本、位置、捷徑目標與安裝紀錄 | 沒有 Visual C++ 可轉散發套件的系統、啟動程式並辨識為安裝版 |
| 4 | 升級後只剩一筆紀錄、執行檔雜湊，以及修改時間較晚的舊檔 | 程式執行中升級 |
| 5 | 降版與同版（重新打包的另一份套件）拒絕，原安裝不變；尚未安裝時指定 `ALLUSERS=1` 會拒絕，沒有殘留 | 已安裝時指定 `ALLUSERS=1` |
| 6 | 放入新檔後失敗，舊版的檔案與紀錄完整復原 | 途中取消，以及復原後啟動 |
| 7 | 程式、捷徑與紀錄移除，偏好與使用者檔案保留 | 無 |
| 1、3、8、9、10 | 無 | 全部 |

- 測試包由同一份原始碼建置成 0.1.0 與 0.1.1，不是正式發行檔。失敗由另一份測試包在交易途中觸發，並留下當時的執行檔為證；安裝前的拒絕不算。
- 每一步的退出碼、安裝紀錄、捷徑、雜湊與哨兵檔都必須相符。需要重新開機、逾時或證據不足一律不通過。
- 結束時移除帳號、設定檔與暫存檔。安裝程式逾時則不強制結束，也不清理，留給執行機銷毀。
- Windows Server 可能以系統政策禁止標準使用者安裝，結果會是退出碼 1625。流程只回報，不會更改政策。

離線模擬，不安裝也不更改系統：

```powershell
pwsh -NoProfile -File packaging\windows\acceptance\test.ps1
pwsh -NoProfile -File packaging\windows\acceptance\handoff-test.ps1
```

第二個需要 Node.js 22。

### 更新交接驗收

`handoff` 只由腳本安裝舊版與最後解除安裝；新版由安裝版自己下載、驗簽、交接、安裝與重開。**已建立並離線模擬，尚未在 GitHub 執行過。**

測試包來自同一份原始碼，但只在一次性副本內多了探針與測試設定，標示為「同源測試版，不是正式發行檔」。正式建置沒有這些內容。

| 項目 | 執行的內容 |
|---|---|
| 辨識安裝版、驗簽、下載寫檔、交接、鎖住的套件、安裝參數、核對、重開、領取結果、清理 | 正式程式 |
| 畫面與「立即更新」按鈕 | 由探針取代，**不算按過** |
| 更新來源 | 改到本機迴路，不連線到 GitHub |
| 公鑰、兩個 `ENABLED` 與舊版指紋 | 當場產生的臨時公鑰、開啟，以及由舊測試包實測的指紋 |
| 清理使用的現在時間 | 只有第一次是真實時間，其餘是測試時鐘；不更改檔案或系統的時間 |

執行後可以涵蓋的部分：

| 步驟 | 必須看到 |
|---|---|
| 簽章錯誤、內容被改、版本不符的套件 | 以對應的原因停止；沒有交接程序與安裝紀錄，原安裝不變 |
| 更新失敗 | 換成新檔後才失敗；舊版完整復原，並由交接程序重開恰好一次 |
| 更新成功 | 三個不同的程序依序是舊版、交接程序與新版；新版恰好重開一次；結果只領取到一次 |
| 清理，更新失敗與成功後各一次 | 剛完成、剛好 24 小時、使用中與指紋不符都保留，超過 24 小時才刪除；來路不明的檔案、更新結果與偏好不變 |

- 安裝參數以安裝程式的命令列與套件自己的紀錄為證。有相反的證據就不通過；沒有取得證據時，摘要寫「待驗」，不可當成已生效。
- 啟動後最多等 10 分鐘。逾時不強制結束任何程序，也不清理，留給執行機銷毀。
- 沒有桌面可能使安裝失敗，此時流程不通過，不會改用其他參數。
- 仍待驗：真正隔天的清理，以及下一節的所有項目。

### 互動驗收清單

以下都**尚未做過**，須由人在**可還原、有桌面的隔離虛擬機**以標準使用者操作，不可在日常電腦執行。先在建置用的電腦產生測試包；這一步只建置，不安裝。兩個資料夾都必須是空的：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\acceptance\handoff-build.ps1 -Repository <儲存庫> -Work <空資料夾> -Kit <另一個空資料夾>
```

把 `Kit` 複製到虛擬機，安裝其中的 `old.msi`，再於該資料夾執行下列指令，然後由開始功能表開啟 FolderHelm：

```powershell
$probe = New-Item -ItemType Directory "$env:LOCALAPPDATA\fha-probe"
$null = New-Item -ItemType Directory "$probe\events"
Copy-Item .\origin $probe -Recurse
Set-Content "$probe\interactive.txt" good -Encoding Ascii
```

`interactive.txt` 決定下載哪一份測試包，更改後須重新開啟程式。每個程序的啟動時間與版本記在 `events`，用來計算重開次數。每一項都從剛安裝舊版的快照開始。

| 項目 | 測試包 | 操作 | 預期 |
|---|---|---|---|
| 版本與內容 | `good` | 開啟程式，等更新提示 | 顯示 0.1.1 與測試版說明，標示目前是 0.1.0 |
| 略過與重查 | `good` | 略過這一版，重開程式；再手動檢查更新 | 重開後不再提示；手動檢查仍找得到 |
| 立即更新 | `good` | 按「立即更新」並完成 | 只重開一次 0.1.1，顯示成功；再開一次不再顯示 |
| 真實取消 | `slow` | 安裝視窗出現後按「取消」 | 顯示已取消，舊版復原並只重開一次 |
| 忙碌 | `good` | 執行另一個產品的安裝套件，在它正在安裝時按「立即更新」 | 顯示另一個安裝正在進行，重開舊版一次 |
| 另一實例 | `good` | 再開一個 FolderHelm，然後按「立即更新」 | 不開始安裝，兩個視窗都保留 |
| 失敗 | `fail` | 按「立即更新」 | 顯示失敗，舊版復原並只重開一次 |
| 重新開機 | `restart` | 按「立即更新」 | 系統不自行重新開機；核對到新版才重開程式 |
| 中斷 | `slow` | 安裝途中登出，再登入並開啟程式 | 顯示結果不明，不宣稱成功 |
| 隔天清理 | `good` | 更新成功後不關機，隔 24 小時以上再開啟程式 | 舊版的交接副本移除；當天開啟時仍保留 |

退出碼 1641（安裝程式已開始重新開機）無法安全地重現，只有 `cargo test` 的離線模擬：`results_are_verified_before_reopening` 涵蓋 1602、1618、1641 與 3010，`interrupted_updates_are_reported_as_unknown` 涵蓋中斷。離線模擬不能代替上表。

## 發行

推送 `v主.次.修` 的 tag 後，`.github/workflows/release.yml` 會在雲端打包、簽署更新清單、建立 GitHub 草稿，並把三個檔案下載回來核對。**它不會公開**，公開由人在覆核後操作。

**已建立並離線測試，尚未在 GitHub 執行過；目前的原始碼會在第一個工作就被拒絕。** 查詢還缺什麼：

```powershell
node packaging\windows\release.mjs precheck --tag v0.1.1
```

| 工作 | 內容 | 權限 |
|---|---|---|
| `check` | 核對 tag、main、版本、開關、更新說明、人工核准與 `verify` 的結果 | 唯讀 |
| `build` | 以 `build.ps1` 建置、打包並檢查，再以公鑰加密 | 唯讀，沒有密鑰 |
| `sign` | 解密、核對套件與候選指紋後，簽署更新清單 | 唯讀，`folderhelm-release` 環境；傳輸私鑰只交給解密的步驟，簽署私鑰只交給簽署的步驟 |
| `draft` | 解密後建立草稿、上傳三個檔案、全部下載回來驗簽並比對 | 可寫入發行，`folderhelm-draft` 環境；只有解密的步驟拿得到傳輸私鑰，沒有簽署私鑰 |

- 四個工作使用不同的執行機，前一個失敗就不會執行下一個。套件的長度與 SHA-256 由建置的工作直接交給後面的工作，不取自一起傳遞的檔案。
- 工作之間以這次執行的 `internal-package-…` 傳遞套件，保留 7 天。公開儲存庫的這類檔案，登入 GitHub 的人就可能下載，因此**裡面只有加密後的 `package.enc`**，不含未加密的 MSI 或執行檔。
- 加密綁定儲存庫、tag、commit、執行編號與次數，以及兩個檔案的長度與 SHA-256。任何一項不同、內容損毀或金鑰不對，都會在簽署或寫入 GitHub 之前停止，不會改用未加密的套件。
- 檔名、長度、SHA-256 與更新清單的簽章仍會出現在公開的執行紀錄，它們不含套件內容。
- 流程不建立、重指或刪除 tag，也不覆寫或刪除任何草稿與發行。
- 簽署的是更新清單，**不是 Windows 的程式碼簽章**，安裝時系統可能顯示警告。

### 傳輸金鑰

**尚未設定**，因此 `check` 會拒絕發行。這是 RSA-3072 金鑰，只用來在工作之間傳遞套件，與簽署更新清單的 Ed25519 金鑰無關，不可共用。

| 部分 | 位置 |
|---|---|
| 公鑰 | `packaging/windows/release-transport.mjs` 的 `PUBLIC_KEY`，可以公開 |
| 私鑰 | GitHub 環境 `folderhelm-release` 與 `folderhelm-draft` 的密鑰 `FOLDERHELM_TRANSPORT_RSA_PKCS8_B64`，兩邊相同 |

簽署私鑰只放在 `folderhelm-release`，**不可放進 `folderhelm-draft`**，否則可以寫入發行的工作也拿得到它。

一次性設定由擁有者進行：

1. 在 GitHub 建立 `folderhelm-draft` 環境，與 `folderhelm-release` 一樣只允許正式 tag 使用。**必須先建立**：流程第一次用到不存在的環境時，GitHub 會自動建立一個沒有任何限制的。
2. 以已登入的 `gh` 執行下列指令。私鑰直接交給 `gh`，不顯示也不寫入檔案；兩個環境都設定成功後，才顯示公鑰。中途失敗就整段重做。
3. 把顯示的公鑰填入 `PUBLIC_KEY`，提交到 `main`。

```powershell
@'
const { generateKeyPairSync } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 3072 });
const input = privateKey.export({ format: 'der', type: 'pkcs8' }).toString('base64');
for (const name of ['folderhelm-release', 'folderhelm-draft']) {
  const { status } = spawnSync('gh', ['secret', 'set', 'FOLDERHELM_TRANSPORT_RSA_PKCS8_B64', '--repo', 'Racious/FolderHelm', '--env', name], { input, stdio: ['pipe', 'inherit', 'inherit'] });
  if (status !== 0) throw new Error(name);
}
console.log(publicKey.export({ format: 'der', type: 'spki' }).toString('base64'));
'@ | node -
```

- **輪替**：確認沒有進行中的發行，再重做第 2、3 步。公鑰隨 tag 固定，因此輪替後，舊 tag 不能再重跑，須提高版號。私鑰不必備份，遺失就輪替。
- **外洩**：拿到私鑰的人可以解開仍保留或先前被下載的 `package.enc`，但不能偽造更新清單的簽章。立即輪替，並刪除尚未公開版本的 `internal-package-…`。

### 發行前

以下每一項都**尚未完成**，依序進行：

1. **main 驗證**：推送到 `main`，確認 `verify` 通過。
2. **隔離實裝**：在 `main` 手動啟動 `installer-acceptance`，`windows` 與 `handoff` 兩段都通過。它會自己把測試副本的開關由 `false` 換成 `true`，因此**必須在開啟正式開關之前完成**；之後再執行會因找不到替換的位置而失敗，須先修改驗收腳本。
3. **互動桌面與跨日清理**：完成「互動驗收清單」與「隔離驗收清單」的其餘項目。
4. **授權裁決**：處理 `THIRD-PARTY-NOTICES.md` 列出的未決事項，並決定聲明如何隨安裝套件提供。
5. **版號與開關**：更新 `Cargo.toml` 與 `Cargo.lock` 的版號，並把 `src/update/download.rs` 與 `src/update/cleanup/startup.rs` 的 `ENABLED` 改為 `true`。`src/update/cleanup/startup/tests.rs` 有一項測試固定確認清理是關閉的，須一併更新。
6. **傳輸金鑰**：完成上面的一次性設定。
7. **更新說明**：把 `CHANGELOG.md` 這一版的標題由「未發布」改成日期，例如 `## 0.1.1（2027-01-31）`。內容會原樣成為發行說明，程式以純文字顯示。
8. **核准**：在 `packaging/windows/release.mjs` 的 `APPROVALS` 填入這一版的版本與每一項的依據。只有審核過證據的人可以填寫；每一版都要重新填。
9. 執行上面的 `precheck`，通過後推送到 `main`，等這個 commit 的 `verify` 通過，**再**推送同一個 commit 的 tag。兩者一起推送時，`check` 會因驗證尚未完成而失敗。

GitHub 端也須先由擁有者確認：`folderhelm-release` 與 `folderhelm-draft` 環境都只允許正式 tag 使用，前者需要核准，而且 tag 不能被重指或刪除。原始碼中的檢查擋不住能修改流程本身的人，這些設定才能。

### 公開前覆核

1. `release` 的四個工作都成功，草稿的 tag、標題、更新說明正確，而且恰好有三個檔案。
2. 從草稿下載三個檔案到空資料夾，以 `verify-update.mjs` 核對（見「簽署更新清單」）。
3. 保存 `draft` 最後一步「以下載的套件核對候選指紋」的輸出，之後要用來核對指紋。執行檔本身只以密文傳遞，無法從 `internal-package-…` 取得。
4. 確認沒有勾選預發行版，再由擁有者手動公開並設為最新版。

### 發布後

1. 確認 [最新發行](https://github.com/Racious/FolderHelm/releases/latest) 是這一版，三個檔案都能不登入下載，再次以 `verify-update.mjs` 核對。
2. 在隔離環境由前一個安裝版實際更新一次。**0.1.0 沒有自動更新，第一次必須手動下載並安裝**，因此第一次能實測的是由 0.1.1 更新到下一版。
3. 確認上面保存的 `PackageSHA256` 與公開的更新清單相同，再核對安裝後的 `folderhelm.exe` 長度與 SHA-256 等於保存的 `Size` 與 `SHA256`。相符後，由「舊版指紋」的第 3 步繼續，加入下一版的 `RELEASES`。

### 失敗與重試

| 停在 | 狀態 | 處理 |
|---|---|---|
| 顯示「加密套件無法解密」「沒有設定 FOLDERHELM_TRANSPORT…」或「不成對」 | 還沒有草稿 | 確認兩個環境的傳輸私鑰都與 `PUBLIC_KEY` 成對，再選「Re-run all jobs」。若金鑰無誤仍失敗，代表收到的內容不是這次建置的，先查明原因 |
| `check`、`build`、`sign` | GitHub 上沒有草稿 | 暫時性的錯誤，或 `verify` 之後才通過：選「Re-run all jobs」。**不要用「Re-run failed jobs」**，它取不到前一次的套件，會直接失敗 |
| `draft`，顯示「草稿 … 已保留」 | 草稿可能不完整，沒有公開 | 先查看草稿與紀錄。確認不需要後，由人刪除草稿，再選「Re-run all jobs」 |
| `draft`，顯示「可能已留下草稿」 | 不確定是否已建立 | 先到發行頁確認，再依上一列處理 |
| 顯示「發行不是草稿」 | 有人在期間公開 | 立即確認內容；三個檔案沒有全部核對過，不可當成正式版 |
| 需要修改原始碼 | tag 已推送 | 不重指 tag。提高版號，從頭進行 |

每次重跑都會重新建置，套件內容與簽章不會沿用。已公開的版本不可替換檔案，一律提高版號。

離線測試，不連線，金鑰都是臨時產生的：

```powershell
node packaging\windows\test-release.mjs
```

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\test-release.ps1
```

## 更新視窗檢視

以固定的假資料開啟真實視窗，不連線、不開啟瀏覽器，偏好只存在 `target\tmp`。最後一個字可換成 `error`、`slow`、`current`、`installer`、`failure`、`finished`、`unknown`、`starting` 或 `busy`。`installer` 與 `failure` 模擬安裝版的更新過程，不會真的下載或安裝。

```powershell
cargo test --locked --test update_window -- --open-window available
```

## 程式結構

`enumerate.rs`（背景列舉）、`listing.rs`（清單狀態）、`entry.rs`、`paths.rs` 與 `update.rs`（更新）不依賴 GPUI；畫面在 `src/ui/`。文字輸入元件改寫自 GPUI 官方範例（Apache-2.0）。
