# rustshot

[English](README.md) | 繁體中文

Clean-room 重寫的 Rust 截圖與錄影工具，目標環境 KDE Plasma Wayland。
0.3.7 起是完整的 KDE Plasma app：自有圖示、Kickoff/KRunner
可搜尋、右鍵 Actions、Discover 可顯示管理。介面採浮動面板版面：上方置中圖示工具列、青藍選區框加 8 個
圓形 handles、選區下方動作列、右下角擷取列。

**非官方專案**：與任何既有截圖工具或桌面環境專案無關聯、未獲背書。
未複製任何上游程式碼、圖示或資產；版面僅參考一般操作習慣，圖示
全部以程式自繪。授權與權利檢查見 `docs/RIGHTS.md`，專案授權
GPL-3.0-or-later（見 `LICENSE`）。

## 特性（0.3.7）

- 擷取直走 KWin `org.kde.KWin.ScreenShot2`（`CaptureActiveScreen` /
  `CaptureWorkspace` / `CaptureActiveWindow`，`native-resolution`
  物理像素），不經 screenshot portal。
- 不常駐：無 daemon、無 tray、無 autostart，複製／取消後即退出；
  存檔後顯示預覽卡（見下），關閉預覽即退出。
  錄影進行中錄影程序常駐屬必要（要持續編碼），停止後即退出。
  （複製時 `wl-copy` 會自己 fork 留在背景持有剪貼簿選取，這是 Wayland
  剪貼簿的標準所有權模型，不是本程式常駐。0.3.7 修複製凍結：
  wl-copy 的 stderr 不可走 pipe，fork 出的持有者會繼承 pipe 使排空
  執行緒 join 永遠阻塞；子程序亦 setsid 分離，不隨本程式退出被帶走。）
- 效能（0.3.12 審計）：擷取轉換直接在 pipe buffer 內完成（峰值
  RSS 少一整幀，1440p 約 14.7 MB）、無標註複製／存檔不複製整幀
  直接編碼、GStreamer 探測延後到真的要用錄影時才跑。
  先前（0.3.11）：PNG 複製／存檔改 deflate level 1（噪聲畫面
  比 level 6 快約 20-30 倍、檔案約大 20%），overlay 不再凍結數秒；
  CJK 字型 move 進 UI toolkit 不再複製（NotoSansCJK 少常駐約
  19 MB）；GStreamer 探測改單次 `gst-inspect` 清單＋快取（原約
  25 個程序）；錄影 log 預設只記 warning/error（設 `GST_DEBUG`
  可恢復詳細 log），軟體 x264 上限 4 threads。
- 上方置中浮動圖示工具列：復原／重做、框選、畫筆、螢光筆、直線、
  箭頭、矩形、橢圓、馬賽克、文字、刪除全部標註、標註設定
  （顏色／粗細）。Hover 顯示繁中 tooltip，選中工具有高亮底色。
  快捷鍵：V/P/H/L/A/R/E/M/T。
- 選區：青藍邊框、8 個圓形 handles 可拖曳縮放、拖選區內部移動、
  方向鍵微調（Shift 為 10px）、選區外變暗。
- 選區下方動作列：尺寸標籤（物理像素）、接受（複製並退出）、取消、
  儲存、另存為（kdialog，fallback zenity）、複製、取出文字
  （系統 tesseract，chi_tra+eng，缺語言包退 eng 並提示；未安裝
  tesseract 時按鈕停用）、匯出下拉（複製／儲存／用預設圖片編輯器開啟）。
  下方空間不足時動作列翻到選區上方。
- 存檔預覽卡：儲存／另存為／匯出儲存成功後不直接退出，overlay
  右下角浮出輕量預覽卡（不開新視窗、不用系統通知）：縮圖、檔名、
  完整存檔路徑、檔案大小。「更改位置」開另存為對話框把已存檔案
  移動過去（move，不留舊檔；目標已存在不覆寫、卡片上報錯）、
  「開啟資料夾」、「複製路徑」。點 overlay 其他地方、Esc、卡片 X
  或約 8 秒倒數結束（滑鼠停在卡片上暫停）即關閉並退出；點卡片
  本身不關閉。複製（接受／Enter）維持直接退出、不顯示預覽；
  CLI `full` 存檔維持終端輸出路徑。
- 右下角列：新的螢幕截圖下拉（矩形區域／全螢幕／目前螢幕／作用中
  視窗，重新擷取前會先隱藏 overlay 避免拍到自己）、新的錄製下拉
  （全螢幕／視窗／選擇器決定，見下）、選項（包含游標、錄系統聲音／
  錄麥克風／錄影時顯示膠囊三個 toggle 持久化到 config.toml、延遲
  秒數、儲存／錄影資料夾、版本與檢查更新、標註顏色／粗細）。
- 螢幕錄影（**可錄聲音**）：經 xdg-desktop-portal ScreenCast 彈出
  KDE 來源選擇器，PipeWire 串流交系統 GStreamer 編碼，幀率可在選項選 30/60/120、游標嵌入畫面。系統聲音（pulsesrc 錄預設輸出 sink 的
  monitor）預設開、麥克風預設關，選項面板 toggle 持久化到
  `~/.config/rustshot/config.toml`，CLI `record --no-audio`／
  `--mic` 可覆寫；雙路都開以 audiomixer 混音，MP4 用 AAC
  （avenc_aac 優先）、WebM 用 Opus。缺音訊元件（pactl／pulsesrc／
  編碼器）時誠實降級無聲並在膠囊／終端／通知說明原因，不讓錄影
  失敗；`rustshot check` 逐項診斷音訊。編碼器依可用性自動選：
  nvh264enc（有 NVIDIA 顯卡時自動優先，專用編碼區塊）／
  vaapih264enc／x264enc／openh264enc（MP4）→ vp9enc／vp8enc（WebM）；
  硬體編碼器啟動失敗會自動降級續錄。120fps 需螢幕更新率、
  compositor 與編碼器都跟得上（螢幕 60Hz 實際就是 60fps）；
  管線以 max-framerate 向 compositor 請求節流，不再接收每個
  更新幀再丟棄（高更新率螢幕錄影卡頓主因）。
  浮動控制膠囊（紅點、計時、停止／隱藏按鈕、完整存檔路徑）
  **預設完全不顯示**，不會被錄進去（Wayland 全螢幕擷取沒有
  單一視窗排除，隱藏是唯一誠實做法；系統匣叫出後會入鏡，
  選單有標示）；用系統匣圖示
  停止（左鍵停止、右鍵選單停止／開啟存檔資料夾／顯示控制膠囊，
  錄影結束圖示消失），或明確 `record --capsule` 顯示膠囊
  （會入鏡）。截圖模式 Ctrl+C 直接複製選區（含標註），
  與複製鍵相同；OCR 面板開啟時 Ctrl+C 複製辨識文字。注意系統匣圖示本身是面板的一部分，全螢幕錄影仍會
  錄到它；視窗錄影本來就不含膠囊。停止走 SIGINT（gst-launch -e 送 EOS 正確收尾
  mp4）→ 3 秒未退出 SIGTERM → 5 秒 SIGKILL 升級，膠囊、系統匣、
  關閉膠囊、`rustshot record --stop` 都同一路徑；被強制停止會
  誠實通知檔案可能損壞。MP4 採 fragment 化（每秒一個 fragment），異常中斷的檔案仍可播到最後完整 fragment；取捨是少數剪輯軟體對 fragmented MP4 支援較弱，mpv/VLC/ffmpeg 正常。程序存活判定讀 /proc 狀態，已退出未收割的 zombie gst-launch 視為已停止，膠囊立即關閉、不再對屍體升級訊號（0.3.5 修復）。存到 XDG 影片目錄底下的「螢幕錄影」（已存在優先）
  或「Screencasts」，檔名 `rustshot-<時間>.mp4/.webm`，目錄自動建立。
  缺 gst-launch／pipewiresrc／編碼器時按鈕停用並在 tooltip 說明缺什麼，
  `rustshot check` 會逐項診斷。
- 自我更新（GitHub Releases）：`rustshot update --check` 查最新版，
  `rustshot update` 下載 `.deb` 與其 `.sha256`、驗證 hash 後以
  `pkexec apt-get install -y` 安裝，失敗保留舊版。更新來源預設為
  `NoahKuowithme/rustshot-kde`，可用環境變數 `RUSTSHOT_UPDATE_REPO`
  或 `~/.config/rustshot/config.toml` 的 `update_repo = "owner/repo"`
  覆寫。選項面板有「檢查更新」按鈕與目前版本；gui 啟動時距上次
  檢查超過 24 小時會背景檢查一次，有新版在 overlay 顯示提示條
  （不強制更新）。注意：原始碼尚未上傳、第一個 Release 尚未發布，
  通道建立前檢查會明確報錯，不會假裝已是最新版。
- 預設存檔目錄：XDG 圖片目錄（讀 `user-dirs.dirs` 的
  `XDG_PICTURES_DIR`，fallback `xdg-user-dir PICTURES`，再 fallback
  `~/Pictures`）底下的截圖子資料夾——已存在的「螢幕截圖」優先，
  其次已存在的「Screenshots」，都不存在時依 locale 建立（zh 建
  「螢幕截圖」，否則「Screenshots」），存檔時自動建立目錄。
  「儲存」、Ctrl+S、匯出「儲存」與「另存為」起始目錄都用它；
  `rustshot check` 會印出解析結果，選項面板也會顯示。
- 文字標註：點選位置輸入，Enter 確認；匯出時以系統 CJK 字型光柵化。
  找不到系統 CJK 字型時文字工具停用、標籤改英文，不顯示豆腐字。

## 已知限制

- `gui` 預設擷取游標所在螢幕；跨螢幕連續框選未做（全螢幕模式可截
  整個 workspace 後在圖上框選）。
- 無釘選、無上傳。系統匣圖示在全螢幕錄影中仍會入鏡（面板區域）；膠囊預設自動隱藏。
- 馬賽克預覽為半透明灰框，實際馬賽克在匯出（複製／存檔）時套用。
- 非 KDE 桌面（portal fallback）未實作，會給明確錯誤訊息。
- 中文 IME 在文字工具內的組字行為未實機驗證。

## 安裝

需求：KDE Plasma Wayland session、`wl-clipboard`（複製）；
錄影需要 `gstreamer1.0-tools`、`gstreamer1.0-pipewire`、
`gstreamer1.0-plugins-base`、`gstreamer1.0-plugins-good`
（編碼器另見 `gstreamer1.0-vaapi`／`gstreamer1.0-plugins-ugly`）；
錄影聲音需要 `gstreamer1.0-pulseaudio`（pulsesrc）、
`pulseaudio-utils`（pactl）、`gstreamer1.0-libav`（avenc_aac），
deb 列為 Recommends，apt 預設會拉入、沒有也能錄（無聲）；
更新需要 `curl`。選用：`tesseract-ocr` + `tesseract-ocr-chi-tra`
（取出文字）、`kdialog` 或 `zenity`（另存為）。

### deb 安裝（建議，自我更新也靠它）

```sh
sudo apt install ./rustshot_0.3.7_amd64.deb
rustshot check
```

deb 把執行檔裝到 `/usr/bin/rustshot`，授權 .desktop 裝到
`/usr/share/applications/rustshot.desktop`（含
`X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`，
`Exec=/usr/bin/rustshot gui`），相依套件由 apt 自動拉入。
若 `check` 顯示未授權：跑 `kbuildsycoca6` 刷新 KDE 服務快取，
或登出再登入後重跑 `check`。全域快捷鍵由 desktop 檔自行註冊
（見「全域快捷鍵」一節）。

與舊版 `~/.local/bin/rustshot` 並存時：PATH 通常 `~/.local/bin`
優先，指令列打 `rustshot` 會跑到舊版；Print 綁定指哪個路徑就跑哪個。
建議裝 deb 後跑舊包的 `./uninstall.sh` 移除 ~/.local 版，
避免混淆（移除前確認 Print 已改綁 `/usr/bin/rustshot gui`）。

### tarball 安裝（原始碼包）

```sh
tar xzf rustshot-0.3.7.tar.gz
cd rustshot-0.3.7
./install.sh
~/.local/bin/rustshot check
```

從 0.1.0–0.2.1 升級：直接覆蓋安裝即可，授權 .desktop 檔不變，不必重新授權。

`install.sh` 會：

1. 把 binary **複製**（不可 symlink）到 `~/.local/bin/rustshot`。
   KWin 以 `/proc/<pid>/exe` 比對授權，symlink 會讓路徑對不上。
2. 寫入 `~/.local/share/applications/rustshot.desktop`，含
   `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`
   （KConfig 逗號清單語法，結尾不可加分號），`Exec=` 為安裝當下展開的絕對路徑。
3. 安裝自有圖示到 `~/.local/share/icons/hicolor/scalable/apps/` 並更新
   icon cache（`gtk-update-icon-cache` 存在時）。
4. 跑 `kbuildsycoca6` 刷新 KDE 服務快取。

若 `check` 顯示未授權：先登出再登入，再跑一次 `check`。

原始碼包不附預編譯 binary；`install.sh` 會用 cargo 從原始碼
建置（需要 Rust 工具鏈，`cargo build --release -j2`）。不想建置就
直接裝 deb。

## 全域快捷鍵

rustshot 用 Plasma 的標準方式註冊全域快捷鍵：desktop 檔宣告
`X-KDE-Shortcuts`，並連結到 `share/kglobalaccel/` 底下（deb 版
`/usr/share/kglobalaccel/`、tarball 版 `~/.local/share/kglobalaccel/`），
所以系統設定 → 快捷鍵搜「rustshot」就找得到，可直接改綁：

- `Print` — 框選截圖（overlay）；**錄影中按 Print 停止錄影**（不跳 overlay）
- 錄影品質：選項面板或 config `record_quality = "high"`（low 6000／balanced 12000／high 20000 預設／ultra 35000 kbps，120fps 自動加倍；`record_bitrate_kbps` 可覆寫）、`record_fps = 30|60|120`、`record_max_height = 0|1080|720`、`record_encoder = "auto"|"nvenc"|"vaapi"|"x264"`；CLI `--fps/--quality/--max-height/--encoder` 可覆寫。VBR、2 秒 GOP
- `Shift+Print` — 全螢幕截圖
- `Meta+Shift+R` — 螢幕錄影

**與 Spectacle 衝突**：它的預設也用 Print／Shift+Print。請先在系統
設定 → 快捷鍵解除 Spectacle 的 Print 綁定（或把 rustshot 改綁其他
鍵），否則兩個一起觸發。安裝或改綁後，跑 `kbuildsycoca6` 或登出再
登入，註冊才生效。`rustshot check` 會診斷宣告與 kglobalaccel 連結
是否就位。

錄影存檔目錄是 XDG 影片目錄底下的「**螢幕錄影**」（不是「螢幕錄製」），
例如 `~/影片/螢幕錄影/rustshot-<時間>.mp4`。錄影中的小膠囊浮窗與
錄完通知都顯示完整路徑，通知還有「開啟資料夾」「播放影片」動作，
不用自己找檔案。錄影失敗（沒有產出檔案）會跳 critical 通知並在
終端印出 log 尾段，不會假裝存好。

## KDE Plasma app 整合

安裝後（deb 或 tarball 皆可）rustshot 是正式的 Plasma app：

- **Kickoff 啟動器 / KRunner**：搜尋「rustshot」「截圖」「screenshot」
  都找得到（desktop 檔含雙語 Name/GenericName/Keywords/Categories），
  顯示自有圖示（青藍選區框加錄影紅點，原創繪製）。
- **右鍵 Actions**：在啟動器或工作列圖示上按右鍵，有「框選截圖」
  「全螢幕截圖」「螢幕錄影」「檢查更新」四個動作（檢查更新開終端
  顯示輸出）。Actions 與主程式同一支 binary，KWin 授權比對的是
  binary 路徑，理論上同樣授權，未實機驗證。
- **工作列釘選**：視窗 app_id 與 desktop 檔一致（`rustshot`），
  工作管理員可正確分組、顯示圖示名稱並釘選；overlay 與錄影控制窗
  都是同一個身分。
- **Discover 軟體中心**：deb 內含 AppStream metainfo
  （`/usr/share/metainfo/rustshot.metainfo.xml`），Discover 能顯示
  名稱、簡介、版本紀錄並管理（移除）此 app。tarball 版不安裝
  metainfo，Discover 只認 deb 版。
- **全域快捷鍵**：desktop 檔宣告加 kglobalaccel 連結註冊，照上一節；
  系統設定 → 快捷鍵裡和 Spectacle 一樣列得出來、可改綁。

## 用法

```sh
rustshot            # 擷取游標所在螢幕，開 overlay（預設 gui）
rustshot gui
rustshot full       # 整個 workspace 存到預設截圖資料夾/rustshot-<時間>.png
rustshot full -o /path/to/out.png
rustshot full --active --cursor
rustshot record     # 錄影：portal 選擇器選螢幕/視窗（系統聲音預設開）
rustshot record --no-audio   # 無聲；--mic 加麥克風；--capsule 膠囊常駐顯示
rustshot record --monitor   # 只允許選螢幕；--window 只允許選視窗
rustshot record --stop      # 停止進行中的錄影
rustshot update --check     # 查 GitHub Releases 最新版
rustshot update             # 下載、驗證 SHA256、安裝新版 deb
rustshot check      # 診斷授權、工具、錄影元件、存檔/錄影目錄、更新來源
rustshot --help
rustshot --version
```

Overlay 按鍵：Enter/Ctrl+C 接受複製、Ctrl+S 儲存、Ctrl+Shift+S 另存為、
Ctrl+Z 復原、Ctrl+Shift+Z 重做、Esc 關選單或取消、方向鍵微調選區。
未框選直接複製／存檔會輸出整張畫面。

## 驗證清單（請在實機逐項確認）

- [ ] `rustshot check` 擷取相關 `[ok]`（tesseract/kdialog 缺失只影響對應功能），
      且「預設存檔目錄」一行指向 XDG 圖片目錄下的螢幕截圖資料夾。
- [ ] 上方工具列置中、圖示可辨識、hover tooltip 是繁中、選中工具有高亮。
- [ ] 框選後青藍邊框加 8 個 handles；拖 handles 縮放、拖內部移動、
      方向鍵微調都正確；雙螢幕（1.1/1.3 scaling）各測一次座標準確性。
- [ ] 動作列在選區下方；選區拉到畫面底部時翻到上方；尺寸標籤為物理像素。
- [ ] 接受／複製貼上正確；儲存落在預設截圖資料夾、另存為（kdialog）
      起始目錄相同；匯出三項都可用。
- [ ] 存檔後右下角預覽卡出現（縮圖／檔名／完整路徑／大小）；點其他
      地方、Esc、X、8 秒倒數（hover 暫停）都關閉退出；更改位置真的
      移動檔案且路徑更新、目標已存在報錯不覆寫；開啟資料夾、複製
      路徑可用。
- [ ] 畫筆、螢光筆（半透明）、直線、箭頭、矩形、橢圓、馬賽克、文字
      各一次，匯出圖片標註正確；復原／重做／刪除全部正確。
- [ ] 文字工具輸入中文（IME 組字）正常，匯出不缺字。
- [ ] 取出文字：辨識結果面板出現、已複製到剪貼簿；未裝 tesseract 時按鈕停用。
- [ ] 新的螢幕截圖四種模式都正確，且截圖裡沒有 overlay 本身；
      選項的包含游標、延遲生效。
- [ ] 新的錄製：portal 選擇器出現、選螢幕與選視窗各錄一段、
      小膠囊浮窗（紅點＋計時＋停止／隱藏＋存檔路徑）可拖曳、1 秒後
      自動隱藏且不入鏡、系統匣選單能叫回；系統聲音錄得到、麥克風
      toggle 生效、雙路混音正常；檔案落在影片/螢幕錄影且可播放
      （含聲音）、錄完通知顯示完整路徑
      且「開啟資料夾」「播放影片」動作可用、
      `rustshot record --stop` 能停、錄完程序退出。
- [ ] deb 安裝後 `rustshot check` 授權通過（必要時 kbuildsycoca6／重登入），
      快捷鍵宣告與 kglobalaccel 連結兩行皆 [ok]。
- [ ] `rustshot update --check` 行為正確（第一個 Release 發布前應明確
      報錯；發布後應正確比較版本）；選項面板檢查更新可用。
- [ ] Esc 取消；截完 `pgrep -a rustshot` 無輸出（不常駐）。
- [ ] Kickoff/KRunner 搜尋得到 rustshot 且圖示正確；右鍵 Actions 四項
      都能啟動（框選/全螢幕截圖授權正常）；工作列可釘選且分組正確；
      Discover 能顯示 rustshot 的名稱、簡介與版本。
- [ ] 系統設定 → 快捷鍵搜得到 rustshot；解除 Spectacle 的 Print 後，
      Print 開 overlay、Shift+Print 存全螢幕截圖、Meta+Shift+R 開始
      錄影；在設定頁改綁後生效。

## 已知未測試項

0.3.7 在無 KDE/Wayland 的 VM 上開發，以下 **未實機測試**：
overlay 版面與手感、雙螢幕 fractional scaling 座標、重新擷取時
隱藏/顯示 overlay 的行為、中文 IME、剪貼簿貼上、OCR 與另存為對話框、
預編譯 binary 與目標系統 glibc 相容性（不合時改原始碼建置）；
**錄影全流程**（portal 選擇器、PipeWire 串流、目標機編碼器可用性、
控制窗 always-on-top、EOS 收尾後檔案可播放性）；
**deb 安裝後的 KWin 授權**（.desktop 在 /usr/share/applications 時
KWin 是否照常授權）；**自我更新全流程**（原始碼尚未上傳、第一個 Release 尚未發布，
下載/驗證/pkexec 安裝未跑過）；**app 整合顯示**（Kickoff/KRunner
搜尋與圖示渲染、右鍵 Actions 啟動與授權、Discover 顯示、工作列
釘選與分組）；**全域快捷鍵註冊**（系統設定 → 快捷鍵是否列出
rustshot、Print／Shift+Print／Meta+Shift+R 是否真的觸發）；
**存檔預覽卡**（外觀、點外關閉手感、hover 暫停倒數、更改位置
移動檔案）；**錄影聲音與膠囊自動隱藏**（pactl 裝置解析、影音
同步、混音、系統匣叫回膠囊）。
0.1.0 已在實機驗證 ScreenShot2 授權擷取可用；擷取後端未變，
`CaptureActiveWindow` 簽名已查介面文件核實但未實機跑過。

已在 VM 驗證：`cargo test` 81 個單元測試（座標/選區幾何、標註模型與
光柵化、像素格式、PNG、存檔/錄影路徑解析、錄影 pipeline 組裝與狀態檔、
更新版本比較與 Release 資產選擇 fixture、授權 desktop 檔
XDG 搜尋與 Exec 比對、desktop 範本 X-KDE-Shortcuts 宣告與
kglobalaccel 連結診斷、存檔預覽卡狀態機與檔案移動、縮圖）、
clippy 無警告、release 編譯、
CLI 錯誤路徑、deb 結構（dpkg-deb --info/--contents、假 root 解包位置與權限）。

## 發版流程（維護者）

改 `Cargo.toml` 的版本號後 push 到 `main`（或手動觸發 workflow），
`.github/workflows/release.yml` 會自動：跑 `cargo test`、建 release
binary、執行 `packaging/build-deb.sh` 建 deb、算 SHA256；若該版本
的 tag/Release 不存在，用 `gh` 建立 Release `v<版本>` 並上傳
`rustshot_<版本>_amd64.deb` 與 `.deb.sha256` 資產；已存在則跳過、
不覆蓋。自我更新就是讀這個 Release 的資產，所以發版不用手動建
Release，改版本號 push 即可。

注意：CI（ubuntu runner）建置的 deb 其 glibc 版本可能與本機打包的
不同；若目標系統 glibc 較舊，CI 版可能跑不起來，屆時改在本機建置
或調整 runner 版本。

## 回退

tarball 版：`./uninstall.sh` 移除 binary、授權 .desktop 檔與圖示。
deb 版：`sudo apt remove rustshot`。Print 鍵綁定請手動改回原本的截圖工具。
- Discord 低錄影模式：選項面板開關或 `record_low_mode = true`／CLI `record --discord`，5 秒自動停止封裝、1080p30、10Mbps H.264+AAC，檔案約 6.4MB（上限 20MB，超限看門狗提早停），膠囊即時顯示倒數與大小。
