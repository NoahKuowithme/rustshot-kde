//! rustshot — clean-room Rust screenshot prototype for KDE Plasma Wayland.
//!
//! Unofficial prototype, not affiliated with any existing screenshot tool.
//! No daemon, no tray, no autostart: capture, annotate, copy/save, exit.

mod annotation;
mod capture;
mod clipboard;
mod config;
mod geometry;
mod image;
mod overlay;
mod preview;
mod record;
mod savepath;
mod tray;
mod update;

use std::path::PathBuf;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() -> &'static str {
    "rustshot — Rust screenshot prototype (KDE Plasma Wayland, unofficial)

USAGE:
    rustshot [gui]              Capture active screen, open overlay (default)
    rustshot full [-o PATH]     Capture whole workspace, save PNG, no overlay
    rustshot record [--types N] Record screen/window via portal picker
                                (N: 1=monitor, 2=window, 3=either;
                                default 3). System audio on by default,
                                microphone off (config.toml toggles);
                                --no-audio disables both, --mic enables
                                the microphone. No rustshot window is
                                shown while recording (it would be
                                recorded; Wayland has no per-window
                                exclusion) — stop via tray icon,
                                Print key, or record --stop;
                                --fps 30|60|120, --quality
                                low|balanced|high|ultra,
                                --max-height 0|1080|720,
                                --encoder auto|nvenc|vaapi|x264;
                                --discord/--low: Discord 低錄影模式
                                (5s auto-stop, <=20MB, 1080p30,
                                10Mbps), --no-low disables
                                (defaults from config.toml / options)
    rustshot record --stop      Stop the recording in progress
                                (also: PrintScreen / `rustshot gui`
                                or `rustshot record` again while
                                recording stops it, no overlay)
    rustshot update --check     Check GitHub Releases for a newer version
    rustshot update             Download, verify SHA256, install the .deb
    rustshot check              Diagnose capture/recording/update setup
    rustshot --help             Show this help
    rustshot --version          Show version

OVERLAY:
    Top icon toolbar (undo/redo, select, pen, highlighter, line, arrow,
    rectangle, ellipse, pixelate, text, delete, settings), cyan selection
    with 8 resize handles, action bar under the selection (accept, cancel,
    save, save-as, copy, extract text via tesseract, export), and a
    bottom-right bar (new screenshot, new recording, options).
    drag            Select / move / resize region, or annotate
    arrows          Nudge selection (Shift = 10px)
    V P H L A R E M T   Tool shortcuts
    Enter, Ctrl+C   Accept: copy selection (or full frame) via wl-copy
    Ctrl+S          Save PNG to the default screenshots folder
                    (XDG Pictures/螢幕截圖 or Screenshots; see `check`)
    Ctrl+Shift+S    Save as (kdialog/zenity)
    Ctrl+Z / Ctrl+Shift+Z   Undo / redo annotation
    Esc             Close menu, or cancel and exit

Notes: no daemon/tray/autostart; the process exits after copy/save/cancel.
While recording, the record process stays resident until stopped.
Update source: RUSTSHOT_UPDATE_REPO env > ~/.config/rustshot/config.toml
update_repo > built-in default. First run install.sh (or install the
.deb) once so KWin authorizes this executable."
}

/// Default save location: <XDG Pictures>/螢幕截圖 (or Screenshots)/
/// rustshot-YYYYMMDD-HHMMSS.png, resolved at runtime by `savepath`.
pub fn default_save_path() -> PathBuf {
    savepath::default_save_dir().join(savepath::default_filename())
}

fn cmd_gui() -> ExitCode {
    // PrintScreen is bound to `rustshot gui`: while recording it
    // stops the recording instead of opening the screenshot
    // overlay on top of the game.
    if record::recording_active() {
        return match record::stop_recording() {
            Ok(msg) => {
                println!("{msg}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("rustshot: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match capture::capture_active_screen(capture::CaptureOptions::default()) {
        Ok(frame) => match overlay::run_overlay(frame.image) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rustshot: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("rustshot: {e}");
            eprintln!("rustshot: 先跑 `rustshot check` 看哪一步出問題。");
            ExitCode::FAILURE
        }
    }
}

fn cmd_full(args: &[String]) -> ExitCode {
    let mut output: Option<PathBuf> = None;
    let mut active_only = false;
    let mut include_cursor = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                i += 1;
                match args.get(i) {
                    Some(p) => output = Some(PathBuf::from(p)),
                    None => {
                        eprintln!("rustshot: -o 後面要接檔案路徑");
                        return ExitCode::from(2);
                    }
                }
            }
            "--active" => active_only = true,
            "--cursor" => include_cursor = true,
            other => {
                eprintln!("rustshot: 不認得的參數 {other}\n\n{}", usage());
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let opts = capture::CaptureOptions {
        include_cursor,
        native_resolution: true,
    };
    let frame = if active_only {
        capture::capture_active_screen(opts)
    } else {
        capture::capture_workspace(opts)
    };
    let frame = match frame {
        Ok(f) => f,
        Err(e) => {
            eprintln!("rustshot: {e}");
            eprintln!("rustshot: 先跑 `rustshot check` 看哪一步出問題。");
            return ExitCode::FAILURE;
        }
    };

    let path = output.unwrap_or_else(default_save_path);
    let png = match frame.image.encode_png() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rustshot: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("rustshot: 無法建立目錄 {}：{e}", parent.display());
                return ExitCode::FAILURE;
            }
        }
    }
    match std::fs::write(&path, png) {
        Ok(()) => {
            println!(
                "saved {} ({}x{})",
                path.display(),
                frame.image.width,
                frame.image.height
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rustshot: 無法寫入 {}：{e}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn cmd_check() -> ExitCode {
    let report = capture::run_check();
    for line in &report.lines {
        println!("{line}");
    }
    if clipboard::wl_copy_available() {
        println!("[ok] wl-copy 可用（複製到剪貼簿）");
    } else {
        println!("[warn] 找不到 wl-copy：複製功能不可用，請安裝 wl-clipboard，或只用存檔");
    }
    let has = record::command_available;
    if has("tesseract") {
        println!("[ok] tesseract 可用（取出文字）");
    } else {
        println!("[warn] 找不到 tesseract：「取出文字」會停用（sudo apt install tesseract-ocr tesseract-ocr-chi-tra）");
    }
    if has("kdialog") || has("zenity") {
        println!("[ok] 另存為對話框可用（kdialog/zenity）");
    } else {
        println!(
            "[warn] 找不到 kdialog/zenity：「另存為」不可用，只能用「儲存」存到預設截圖資料夾"
        );
    }
    println!(
        "[ok] 預設存檔目錄：{}（不存在時存檔自動建立）",
        savepath::default_save_dir().display()
    );
    let availability = record::detect_availability();
    if availability.gst_launch {
        println!("[ok] gst-launch-1.0 可用（錄影編碼）");
    } else {
        println!("[warn] 找不到 gst-launch-1.0：錄影不可用（sudo apt install gstreamer1.0-tools）");
    }
    if availability.pipewire_src {
        println!("[ok] pipewiresrc 可用（錄影來源）");
    } else {
        println!("[warn] pipewiresrc 不可用：錄影不可用（sudo apt install gstreamer1.0-pipewire）");
    }
    match availability.encoder {
        Some(enc) => println!(
            "[ok] 錄影編碼器：{}（.{}）{}",
            enc.element(),
            enc.extension(),
            if enc.element() == "vaapih264enc" { "（硬體編碼）" } else { "（軟體編碼，遊戲中較吃 CPU；裝 gstreamer1.0-vaapi 可啟用硬編）" }
        ),
        None => {
            if availability.gst_launch {
                println!(
                    "[warn] 沒有可用的錄影編碼器（vaapih264enc/x264enc/openh264enc/vp9enc/vp8enc）"
                );
            }
        }
    }
    println!(
        "[ok] 預設錄影目錄：{}（不存在時錄影自動建立）",
        savepath::default_record_dir().display()
    );
    let audio = record::detect_audio();
    if audio.pactl {
        println!("[ok] pactl 可用（音訊裝置解析）");
    } else {
        println!("[warn] 找不到 pactl：錄影聲音不可用（sudo apt install pulseaudio-utils）");
    }
    match &audio.default_sink {
        Some(sink) => println!("[ok] 預設輸出：{sink}（系統聲音錄 {sink}.monitor）"),
        None => println!("[warn] 讀不到預設輸出裝置：系統聲音不可用"),
    }
    match &audio.default_source {
        Some(source) => println!("[ok] 預設麥克風：{source}"),
        None => println!("[warn] 讀不到預設麥克風裝置"),
    }
    if audio.pulsesrc {
        println!("[ok] pulsesrc 可用（錄影聲音來源）");
    } else {
        println!("[warn] pulsesrc 不可用：錄影無聲（sudo apt install gstreamer1.0-pulseaudio）");
    }
    match audio.aac_encoder {
        Some(enc) => println!("[ok] AAC 編碼器：{enc}（MP4 聲音）"),
        None => {
            println!("[warn] 沒有 AAC 編碼器：MP4 錄影無聲（sudo apt install gstreamer1.0-libav）")
        }
    }
    if audio.opus_encoder {
        println!("[ok] Opus 編碼器：opusenc（WebM 聲音）");
    } else {
        println!("[warn] 沒有 Opus 編碼器：WebM 錄影無聲（gstreamer1.0-plugins-base）");
    }
    let cfg = config::load();
    {
        println!(
            "[ok] 錄影偏好：系統聲音{}、麥克風{}、膠囊{}、{}fps、畫質{}（{} kbps）、解析度{}、編碼器{}（選項面板或 ~/.config/rustshot/config.toml）",
            if cfg.system_audio() { "開" } else { "關" },
            if cfg.microphone() { "開" } else { "關" },
            "永不顯示（錄影期間無任何 rustshot 視窗）",
            cfg.record_fps(),
            cfg.record_quality(),
            cfg.record_bitrate_kbps(),
            if cfg.record_max_height() == 0 {
                "原生".to_string()
            } else {
                format!("{}p", cfg.record_max_height())
            },
            cfg.record_encoder()
        );
        println!(
            "[{}] NVIDIA GPU {}（NVENC 自動選用條件）",
            if record::nvidia_gpu_present() { "ok" } else { "warn" },
            if record::nvidia_gpu_present() { "存在" } else { "不存在，自動改用 VAAPI/x264" }
        );
    }
    let (repo, source) = update::resolve_repo(
        std::env::var("RUSTSHOT_UPDATE_REPO").ok().as_deref(),
        cfg.update_repo.as_deref(),
    );
    println!(
        "[ok] 更新來源：{repo}（{source}）；目前版本 {}",
        update::CURRENT_VERSION
    );
    if report.capture_ok {
        println!("結論：擷取後端可用，可以綁 Print 鍵使用。");
        ExitCode::SUCCESS
    } else {
        println!("結論：擷取後端還不能用，照上面 [fail] 的提示處理。");
        ExitCode::FAILURE
    }
}

fn cmd_record(args: &[String]) -> ExitCode {
    let mut types: u32 = record::SOURCE_MONITOR | record::SOURCE_WINDOW;
    let cfg = config::load();
    let mut system_audio = cfg.system_audio();
    let mut microphone = cfg.microphone();
    let mut fps = cfg.record_fps();
    let mut quality: &'static str = match cfg.record_quality() { "low" => "low", "balanced" => "balanced", "ultra" => "ultra", _ => "high" };
    let mut max_height = cfg.record_max_height();
    let mut low_mode = cfg.low_mode();
    let mut encoder_pref: &'static str = match cfg.record_encoder() { "nvenc" => "nvenc", "vaapi" => "vaapi", "x264" => "x264", _ => "auto" };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--stop" => {
                return match record::stop_recording() {
                    Ok(msg) => {
                        println!("{msg}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("rustshot: {e}");
                        ExitCode::FAILURE
                    }
                };
            }
            "--types" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<u32>().ok()) {
                    Some(n) if n == 1 || n == 2 || n == 3 => types = n,
                    _ => {
                        eprintln!("rustshot: --types 後面要接 1（螢幕）、2（視窗）或 3（兩者）");
                        return ExitCode::from(2);
                    }
                }
            }
            "--monitor" => types = record::SOURCE_MONITOR,
            "--window" => types = record::SOURCE_WINDOW,
            "--no-audio" => {
                system_audio = false;
                microphone = false;
            }
            "--mic" => microphone = true,
            // Deprecated no-op: a capsule would be recorded, and
            // Wayland has no per-window capture exclusion, so no
            // rustshot window is ever shown while recording.
            "--capsule" => eprintln!("rustshot: --capsule 已廢棄並忽略：錄影期間不顯示任何 rustshot 視窗（會被錄進去）"),
            "--discord" | "--low" => low_mode = true,
            "--no-low" => low_mode = false,
            "--fps" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<u32>().ok()) {
                    Some(n) if (10..=120).contains(&n) => fps = n,
                    _ => {
                        eprintln!("rustshot: --fps 後面要接 10-120（預設 30，遊戲友善；120 需螢幕更新率/compositor/編碼器跟得上）");
                        return ExitCode::from(2);
                    }
                }
            }
            "--quality" => {
                i += 1;
                match args.get(i).map(|v| v.as_str()) {
                    Some(q @ ("low" | "balanced" | "high" | "ultra")) => {
                        quality = match q { "low" => "low", "balanced" => "balanced", "ultra" => "ultra", _ => "high" }
                    }
                    _ => {
                        eprintln!("rustshot: --quality 後面要接 low|balanced|high|ultra");
                        return ExitCode::from(2);
                    }
                }
            }
            "--max-height" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<u32>().ok()) {
                    Some(h @ (0 | 720 | 1080)) => max_height = h,
                    _ => {
                        eprintln!("rustshot: --max-height 後面要接 0（原生）|1080|720");
                        return ExitCode::from(2);
                    }
                }
            }
            "--encoder" => {
                i += 1;
                match args.get(i).map(|v| v.as_str()) {
                    Some(e @ ("auto" | "nvenc" | "vaapi" | "x264")) => {
                        encoder_pref = match e { "nvenc" => "nvenc", "vaapi" => "vaapi", "x264" => "x264", _ => "auto" }
                    }
                    _ => {
                        eprintln!("rustshot: --encoder 後面要接 auto|nvenc|vaapi|x264");
                        return ExitCode::from(2);
                    }
                }
            }
            other => {
                eprintln!("rustshot: 不認得的參數 {other}\n\n{}", usage());
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    // Discord low mode overrides fps/resolution/bitrate so a 5 s
    // clip stays far under 20 MB; encoder preference is kept.
    if low_mode {
        fps = config::LOW_MODE_FPS;
        max_height = config::LOW_MODE_MAX_HEIGHT;
        quality = "low";
    }
    // Bitrate after fps/quality overrides settle (120 fps scales).
    let bitrate_kbps = if low_mode { config::LOW_MODE_BITRATE_KBPS } else {
        let mut c = cfg.clone();
        c.record_quality = Some(quality.to_string());
        c.record_bitrate_kbps_for_fps(fps)
    };
    // Toggle: `rustshot record` while already recording stops it.
    if record::recording_active() {
        return match record::stop_recording() {
            Ok(msg) => { println!("{msg}"); ExitCode::SUCCESS }
            Err(e) => { eprintln!("rustshot: {e}"); ExitCode::FAILURE }
        };
    }
    match record::run_record(record::RecordOptions {
        types,
        system_audio,
        microphone,
        fps,
        bitrate_kbps,
        quality,
        max_height,
        encoder_pref,
        low_mode,
    }) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rustshot: {e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_update(args: &[String]) -> ExitCode {
    let check_only = match args {
        [] => false,
        [flag] if flag == "--check" => true,
        _ => {
            eprintln!("rustshot: 用法 rustshot update [--check]\n\n{}", usage());
            return ExitCode::from(2);
        }
    };
    let cfg = config::load();
    let (repo, source) = update::resolve_repo(
        std::env::var("RUSTSHOT_UPDATE_REPO").ok().as_deref(),
        cfg.update_repo.as_deref(),
    );
    println!(
        "更新來源：{repo}（{source}）；目前版本 {}",
        update::CURRENT_VERSION
    );
    let release = match update::fetch_latest(&repo) {
        Ok(r) => {
            let _ = config::save_last_update_check(update::now_unix());
            r
        }
        Err(e) => {
            eprintln!("rustshot: 檢查更新失敗：{e}");
            return ExitCode::FAILURE;
        }
    };
    println!("最新版本：{}（資產 {}）", release.tag, release.deb.name);
    if !update::is_newer(&release.version) {
        println!("已是最新版，不需更新。");
        return ExitCode::SUCCESS;
    }
    if check_only {
        println!("有新版可用，執行 rustshot update 安裝。");
        return ExitCode::SUCCESS;
    }
    println!("下載並驗證 SHA256 中…");
    match update::download_and_install(&release) {
        Ok(path) => {
            println!(
                "已更新到 {}（安裝包 {}）。重新啟動 rustshot 生效。",
                release.tag,
                path.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rustshot: 更新失敗：{e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        None | Some("gui") => cmd_gui(),
        Some("full") => cmd_full(&args[1..]),
        Some("record") => cmd_record(&args[1..]),
        Some("update") => cmd_update(&args[1..]),
        Some("check") => cmd_check(),
        // Detached recording-finished notification helper (internal).
        Some("__notify-recording") => {
            if let (Some(path), Some(size)) = (args.get(1), args.get(2)) {
                record::run_notify_helper(
                    std::path::Path::new(path),
                    size.parse().unwrap_or(0),
                    args.get(3).map(|v| v == "1").unwrap_or(false),
                );
            }
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | Some("help") => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Some("--version") | Some("-V") | Some("version") => {
            println!("rustshot {VERSION}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("rustshot: 不認得的指令 {other}\n\n{}", usage());
            ExitCode::from(2)
        }
    }
}
