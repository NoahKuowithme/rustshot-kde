//! Screen capture backend: KWin's `org.kde.KWin.ScreenShot2` D-Bus
//! interface (the same restricted interface the desktop's own screenshot
//! tool uses). Interface shape, verified against the interface XML shipped
//! with KWin-derived shells and the KWin class documentation:
//!
//!   dest:      org.kde.KWin
//!   path:      /org/kde/KWin/ScreenShot2
//!   interface: org.kde.KWin.ScreenShot2
//!   CaptureWorkspace(options: a{sv}, pipe: h)    -> results: a{sv}
//!   CaptureActiveScreen(options: a{sv}, pipe: h) -> results: a{sv}
//!
//! options keys (all bool): "include-cursor", "include-decoration",
//! "native-resolution". results keys: "type" (s, currently "raw"),
//! "width" (u), "height" (u), "stride" (u), "format" (u, QImage::Format).
//! Raw pixels are written to the pipe fd.
//!
//! Authorization: KWin only serves callers whose executable is named by
//! the Exec= line of a .desktop file declaring
//! X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2. install.sh
//! sets that up; without it KWin replies with a NoAuthorized error.
//!
//! A portal (org.freedesktop.portal.Screenshot) fallback for non-KDE
//! desktops is intentionally not implemented in this prototype; the error
//! messages say so instead of failing silently.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::sync::mpsc;
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedFd as ZOwnedFd, OwnedValue, Value};

use crate::image::{qimage_format, Image, ImageError};

const KWIN_DEST: &str = "org.kde.KWin";
const SCREENSHOT_PATH: &str = "/org/kde/KWin/ScreenShot2";
const SCREENSHOT_IFACE: &str = "org.kde.KWin.ScreenShot2";

#[derive(Debug)]
pub enum CaptureError {
    /// No session bus at all (not a graphical login session).
    NoSessionBus(String),
    /// org.kde.KWin has no owner: not running under KWin.
    KwinNotRunning,
    /// KWin refused: this executable is not authorized (see install.sh).
    NotAuthorized(String),
    /// KWin answered but the payload was unusable.
    BadReply(String),
    Image(ImageError),
    Other(String),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaptureError::NoSessionBus(msg) => write!(
                f,
                "連不上 session D-Bus（{msg}）。請在圖形桌面登入後再執行，不要用純 SSH/tty。"
            ),
            CaptureError::KwinNotRunning => write!(
                f,
                "找不到 KWin（org.kde.KWin 無人持有）：目前不是 KDE Plasma Wayland session。\
                 本原型第一期只支援 KWin，portal fallback 尚未實作。"
            ),
            CaptureError::NotAuthorized(msg) => write!(
                f,
                "KWin 拒絕擷取：這個執行檔未被授權（{msg}）。\
                 請先跑 ./install.sh 安裝（它會寫入授權用的 .desktop 檔），\
                 若已安裝，請登出再登入後重試。"
            ),
            CaptureError::BadReply(msg) => write!(f, "KWin 回覆異常：{msg}"),
            CaptureError::Image(e) => write!(f, "{e}"),
            CaptureError::Other(msg) => write!(f, "擷取失敗：{msg}"),
        }
    }
}

impl std::error::Error for CaptureError {}

impl From<ImageError> for CaptureError {
    fn from(e: ImageError) -> Self {
        CaptureError::Image(e)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureOptions {
    pub include_cursor: bool,
    pub native_resolution: bool,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            include_cursor: false,
            native_resolution: true,
        }
    }
}

#[derive(Debug)]
pub struct CapturedFrame {
    pub image: Image,
    /// QImage::Format code KWin reported (for diagnostics).
    pub format_code: u32,
}

fn session_connection() -> Result<Connection, CaptureError> {
    Connection::session().map_err(|e| CaptureError::NoSessionBus(e.to_string()))
}

/// Used by `rustshot check` diagnostics only; the capture hot
/// path skips this round trip (see capture_with_method).
fn kwin_has_owner(conn: &Connection) -> Result<bool, CaptureError> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(KWIN_DEST,),
        )
        .map_err(|e| CaptureError::Other(e.to_string()))?;
    reply
        .body()
        .deserialize::<bool>()
        .map_err(|e| CaptureError::BadReply(e.to_string()))
}

/// ScreenShot2 API version reported by KWin, if reachable.
pub fn screenshot_api_version(conn: &Connection) -> Option<u32> {
    let reply = conn
        .call_method(
            Some(KWIN_DEST),
            SCREENSHOT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(SCREENSHOT_IFACE, "Version"),
        )
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    u32::try_from(value).ok()
}

fn classify_zbus_error(e: zbus::Error) -> CaptureError {
    match &e {
        zbus::Error::MethodError(name, detail, _) => {
            let name = name.as_str();
            let detail = detail.clone().unwrap_or_default();
            if name.contains("NoAuthorized") || detail.contains("not authorized") {
                CaptureError::NotAuthorized(format!("{name}: {detail}"))
            } else if name.contains("ServiceUnknown") || name.contains("NameHasNoOwner") {
                CaptureError::KwinNotRunning
            } else {
                CaptureError::Other(format!("{name}: {detail}"))
            }
        }
        _ => CaptureError::Other(e.to_string()),
    }
}

fn capture_with_method(method: &str, opts: CaptureOptions) -> Result<CapturedFrame, CaptureError> {
    // No NameHasOwner pre-check: it was an extra D-Bus round trip
    // on every screenshot, and a missing KWin already surfaces as
    // ServiceUnknown/NameHasNoOwner from the capture call itself
    // (classified to KwinNotRunning below).
    let conn = session_connection()?;

    let (mut reader, writer) =
        std::io::pipe().map_err(|e| CaptureError::Other(format!("建立 pipe 失敗：{e}")))?;
    // Best-effort 1 MiB pipe (default 64 KiB): a 1440p frame is
    // ~15 MB, so fewer wakeups/context switches while KWin writes.
    #[cfg(unix)]
    unsafe {
        use std::os::fd::AsRawFd;
        libc::fcntl(reader.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20);
    }

    // KWin writes the pixels to the pipe; a full frame is far larger than
    // the pipe buffer, so drain it on a thread while the call is in flight
    // to avoid both sides blocking on each other.
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        // Pre-sized: read_to_end on an empty Vec reallocates and
        // copies the frame several times while it grows to ~15 MB.
        let mut buf = Vec::with_capacity(16 << 20);
        let _ = reader.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("include-cursor", Value::Bool(opts.include_cursor));
    options.insert("include-decoration", Value::Bool(true));
    options.insert("native-resolution", Value::Bool(opts.native_resolution));

    let fd: ZOwnedFd = ZOwnedFd::from(OwnedFd::from(writer));
    let reply = conn
        .call_method(
            Some(KWIN_DEST),
            SCREENSHOT_PATH,
            Some(SCREENSHOT_IFACE),
            method,
            &(options, fd),
        )
        .map_err(classify_zbus_error)?;

    let results: HashMap<String, OwnedValue> = reply
        .body()
        .deserialize()
        .map_err(|e| CaptureError::BadReply(e.to_string()))?;

    let get_u32 =
        |key: &str| -> Option<u32> { results.get(key).and_then(|v| u32::try_from(v.clone()).ok()) };
    let width =
        get_u32("width").ok_or_else(|| CaptureError::BadReply("results 缺少 width".into()))?;
    let height =
        get_u32("height").ok_or_else(|| CaptureError::BadReply("results 缺少 height".into()))?;
    let stride =
        get_u32("stride").ok_or_else(|| CaptureError::BadReply("results 缺少 stride".into()))?;
    // Older KWin may omit "format"; its raw frames were ARGB32 premultiplied.
    let format_code = get_u32("format").unwrap_or(qimage_format::ARGB32_PREMULTIPLIED);

    let bytes = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| CaptureError::BadReply("等不到 pipe 上的像素資料（逾時）".into()))?;

    // Owned: converts in place, no second full-frame allocation.
    let image = Image::from_kwin_raw_owned(bytes, width, height, stride, format_code)?;
    Ok(CapturedFrame { image, format_code })
}

/// Capture the monitor under the pointer, at native (physical) resolution.
pub fn capture_active_screen(opts: CaptureOptions) -> Result<CapturedFrame, CaptureError> {
    capture_with_method("CaptureActiveScreen", opts)
}

/// Capture the whole virtual workspace (all monitors composited by KWin).
pub fn capture_workspace(opts: CaptureOptions) -> Result<CapturedFrame, CaptureError> {
    capture_with_method("CaptureWorkspace", opts)
}

/// Capture the currently active window. Signature verified against the
/// KWin ScreenShotDBusInterface2 class documentation:
/// `CaptureActiveWindow(options: a{sv}, pipe: h) -> results: a{sv}`,
/// the same shape as CaptureActiveScreen.
pub fn capture_active_window(opts: CaptureOptions) -> Result<CapturedFrame, CaptureError> {
    capture_with_method("CaptureActiveWindow", opts)
}

/// Plain-language diagnostics for `rustshot check`.
pub struct CheckReport {
    pub lines: Vec<String>,
    pub capture_ok: bool,
}

/// Outcome of looking for the authorization .desktop file across the
/// XDG data directories (user install under ~/.local/share and the
/// system-wide deb install under /usr/share both count).
#[derive(Debug, PartialEq, Eq)]
enum DesktopAuth {
    /// Declares ScreenShot2 and Exec= names the running executable.
    Authorized(std::path::PathBuf),
    /// Declares ScreenShot2 but Exec= names a different executable
    /// (e.g. a stale ~/.local install shadowing the deb one).
    ExecMismatch(std::path::PathBuf, String),
    /// A rustshot.desktop exists but lacks the declaration.
    NoDeclaration(std::path::PathBuf),
    /// No rustshot.desktop anywhere in the search path.
    NotFound,
}

/// applications/ directories in XDG search order: XDG_DATA_HOME first
/// (default ~/.local/share), then each XDG_DATA_DIRS entry (default
/// /usr/local/share:/usr/share). Relative entries are ignored, per spec.
fn desktop_search_dirs(
    home: Option<&std::path::Path>,
    data_home: Option<&str>,
    data_dirs: Option<&str>,
) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    let data_home = match data_home {
        Some(v) if std::path::Path::new(v).is_absolute() => Some(std::path::PathBuf::from(v)),
        _ => home.map(|h| h.join(".local/share")),
    };
    if let Some(d) = data_home {
        dirs.push(d.join("applications"));
    }
    let data_dirs = data_dirs.unwrap_or("/usr/local/share:/usr/share");
    for entry in data_dirs.split(':') {
        let p = std::path::Path::new(entry);
        if p.is_absolute() {
            dirs.push(p.join("applications"));
        }
    }
    dirs
}

/// Parse the [Desktop Entry] group of a .desktop file: returns
/// (declares ScreenShot2, Exec= value). Action groups are ignored so
/// their Exec= lines never confuse the authorization check.
fn parse_desktop_entry(text: &str) -> (bool, Option<String>) {
    let mut in_main = false;
    let mut declares = false;
    let mut exec = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some(v) = line.strip_prefix("X-KDE-DBUS-Restricted-Interfaces=") {
            declares = v
                .split(',')
                .any(|iface| iface.trim() == "org.kde.KWin.ScreenShot2");
        } else if let Some(v) = line.strip_prefix("Exec=") {
            exec = Some(v.trim().to_string());
        }
    }
    (declares, exec)
}

/// Does an Exec= value name this executable? Compares the first token
/// (the program, optionally double-quoted) against the exe path.
fn exec_matches_exe(exec: &str, exe: &std::path::Path) -> bool {
    let program = if let Some(rest) = exec.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        exec.split_whitespace().next().unwrap_or("")
    };
    std::path::Path::new(program) == exe
}

/// Search `dirs` (in order) for rustshot.desktop and classify the best
/// match for `exe`. A fully matching entry anywhere wins; otherwise a
/// declaring-but-mismatched entry is reported (it explains a KWin
/// refusal better than "not found").
fn find_desktop_auth(dirs: &[std::path::PathBuf], exe: &std::path::Path) -> DesktopAuth {
    let mut mismatch = None;
    let mut no_declaration = None;
    for dir in dirs {
        let path = dir.join("rustshot.desktop");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (declares, exec) = parse_desktop_entry(&text);
        if declares {
            match exec {
                Some(exec) if exec_matches_exe(&exec, exe) => {
                    return DesktopAuth::Authorized(path);
                }
                Some(exec) => {
                    mismatch.get_or_insert((path, exec));
                }
                None => {
                    no_declaration.get_or_insert(path);
                }
            }
        } else {
            no_declaration.get_or_insert(path);
        }
    }
    if let Some((path, exec)) = mismatch {
        DesktopAuth::ExecMismatch(path, exec)
    } else if let Some(path) = no_declaration {
        DesktopAuth::NoDeclaration(path)
    } else {
        DesktopAuth::NotFound
    }
}

/// One desktop group (main entry or a Desktop Action) with the fields
/// the shortcut diagnostics care about.
#[derive(Debug, PartialEq, Eq)]
struct DesktopGroup {
    /// "Desktop Entry" for the main group, action id otherwise.
    id: String,
    exec: Option<String>,
    /// X-KDE-Shortcuts= value, if declared. Plasma's Shortcuts settings
    /// and the kglobalaccel daemon only list/register entries that
    /// declare this; without it the app is invisible there.
    shortcuts: Option<String>,
}

/// Parse every group of a .desktop file, keeping Exec= and
/// X-KDE-Shortcuts= per group.
fn parse_desktop_groups(text: &str) -> Vec<DesktopGroup> {
    let mut groups: Vec<DesktopGroup> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let name = &line[1..line.len() - 1];
            let id = name
                .strip_prefix("Desktop Action ")
                .unwrap_or(name)
                .to_string();
            groups.push(DesktopGroup {
                id,
                exec: None,
                shortcuts: None,
            });
            continue;
        }
        let Some(group) = groups.last_mut() else {
            continue;
        };
        if let Some(v) = line.strip_prefix("Exec=") {
            group.exec = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("X-KDE-Shortcuts=") {
            group.shortcuts = Some(v.trim().to_string());
        }
    }
    groups
}

/// The kglobalaccel registration link for a data directory layout:
/// <data>/kglobalaccel/rustshot.desktop -> ../applications/rustshot.desktop.
/// `app_dirs` are the applications/ dirs from desktop_search_dirs; the
/// link lives in the sibling kglobalaccel/ dir of the same data root.
/// Returns the first existing symlink (broken links count: the link
/// itself is the registration, its target is checked separately).
fn find_kglobalaccel_link(app_dirs: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    for dir in app_dirs {
        let Some(root) = dir.parent() else { continue };
        let link = root.join("kglobalaccel/rustshot.desktop");
        if link
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Some(link);
        }
    }
    None
}

pub fn run_check() -> CheckReport {
    let mut lines = Vec::new();
    let conn = match session_connection() {
        Ok(c) => {
            lines.push("[ok] session D-Bus 可連線".to_string());
            c
        }
        Err(e) => {
            lines.push(format!("[fail] {e}"));
            return CheckReport {
                lines,
                capture_ok: false,
            };
        }
    };

    match kwin_has_owner(&conn) {
        Ok(true) => lines.push("[ok] KWin 正在執行（org.kde.KWin 有持有者）".to_string()),
        Ok(false) => {
            lines.push(
                "[fail] KWin 不在：目前不是 KDE Plasma Wayland session，\
                 portal fallback 第一期未實作"
                    .to_string(),
            );
            return CheckReport {
                lines,
                capture_ok: false,
            };
        }
        Err(e) => {
            lines.push(format!("[fail] 查詢 KWin 失敗：{e}"));
            return CheckReport {
                lines,
                capture_ok: false,
            };
        }
    }

    match screenshot_api_version(&conn) {
        Some(v) => lines.push(format!("[ok] ScreenShot2 API version = {v}")),
        None => {
            lines.push("[warn] 讀不到 ScreenShot2 Version 屬性（舊版 KWin 可能沒有）".to_string())
        }
    }

    // Desktop-file authorization hint: search every XDG data directory
    // so both the ~/.local install and the system-wide deb install
    // (/usr/share/applications) are recognized.
    {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let dirs = desktop_search_dirs(
            home.as_deref(),
            std::env::var("XDG_DATA_HOME").ok().as_deref(),
            std::env::var("XDG_DATA_DIRS").ok().as_deref(),
        );
        let exe = std::env::current_exe().unwrap_or_default();
        let auth = find_desktop_auth(&dirs, &exe);
        let desktop_path = match &auth {
            DesktopAuth::Authorized(path)
            | DesktopAuth::ExecMismatch(path, _)
            | DesktopAuth::NoDeclaration(path) => Some(path.clone()),
            DesktopAuth::NotFound => None,
        };
        match auth {
            DesktopAuth::Authorized(path) => lines.push(format!(
                "[ok] 授權 .desktop 檔存在且含 ScreenShot2 宣告：{}",
                path.display()
            )),
            DesktopAuth::ExecMismatch(path, exec) => lines.push(format!(
                "[warn] {} 的 Exec= 與目前執行檔路徑不一致（Exec={exec}）；\
                 KWin 以執行檔路徑比對授權，請移除舊安裝或從該 Exec= 的位置執行",
                path.display()
            )),
            DesktopAuth::NoDeclaration(path) => lines.push(format!(
                "[warn] {} 缺少 ScreenShot2 授權宣告，請重跑 install.sh 或重裝 deb",
                path.display()
            )),
            DesktopAuth::NotFound => lines.push(
                "[warn] 在 XDG 資料目錄找不到 rustshot.desktop，尚未安裝授權檔；\
                 請跑 ./install.sh 或安裝 deb"
                    .to_string(),
            ),
        }

        // Shortcut registration: Plasma's Shortcuts settings list only
        // entries declaring X-KDE-Shortcuts, and kglobalaccel registers
        // them via the kglobalaccel/ symlink. Diagnose both so a missing
        // entry in System Settings is explainable from `check` alone.
        let declared = desktop_path
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| {
                parse_desktop_groups(&text)
                    .into_iter()
                    .find(|g| g.id == "Desktop Entry")
                    .and_then(|g| g.shortcuts)
            });
        match declared {
            Some(keys) => lines.push(format!(
                "[ok] 快捷鍵宣告 X-KDE-Shortcuts={keys}（系統設定 → 快捷鍵搜 rustshot 可改綁；\
                 與 Spectacle 預設衝突時請先解除其 Print 綁定）"
            )),
            None => lines.push(
                "[warn] .desktop 缺少 X-KDE-Shortcuts 宣告：系統設定 → 快捷鍵不會列出 rustshot；\
                 請升級到 0.3.2 以上並重裝，之後跑 kbuildsycoca6 或重新登入"
                    .to_string(),
            ),
        }
        match find_kglobalaccel_link(&dirs) {
            Some(link) => {
                let target = std::fs::read_link(&link)
                    .map(|t| t.display().to_string())
                    .unwrap_or_else(|_| "?".to_string());
                lines.push(format!(
                    "[ok] kglobalaccel 註冊連結存在：{} -> {target}",
                    link.display()
                ));
            }
            None => lines.push(
                "[warn] 找不到 kglobalaccel/rustshot.desktop 連結：全域快捷鍵可能不會註冊；\
                 請升級到 0.3.2 以上並重裝，之後跑 kbuildsycoca6 或重新登入"
                    .to_string(),
            ),
        }
    }

    // The real probe: actually capture (and discard) one frame.
    match capture_active_screen(CaptureOptions::default()) {
        Ok(frame) => {
            lines.push(format!(
                "[ok] 授權擷取成功：{}x{}，format 代碼 {}",
                frame.image.width, frame.image.height, frame.format_code
            ));
            CheckReport {
                lines,
                capture_ok: true,
            }
        }
        Err(e) => {
            lines.push(format!("[fail] 授權擷取失敗：{e}"));
            CheckReport {
                lines,
                capture_ok: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustshot-capture-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_desktop(dir: &Path, exec: &str, declares: bool) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("rustshot.desktop");
        let decl = if declares {
            "X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2\n"
        } else {
            ""
        };
        std::fs::write(
            &path,
            format!(
                "[Desktop Entry]\nType=Application\nExec={exec} gui\n{decl}\
                 [Desktop Action FullScreenshot]\nExec={exec} full\n"
            ),
        )
        .unwrap();
        path
    }

    #[test]
    fn search_dirs_order_and_defaults() {
        let home = Path::new("/home/example");
        let dirs = desktop_search_dirs(Some(home), None, None);
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/home/example/.local/share/applications"),
                PathBuf::from("/usr/local/share/applications"),
                PathBuf::from("/usr/share/applications"),
            ]
        );
        // Explicit XDG values win; relative entries are ignored.
        let dirs = desktop_search_dirs(
            Some(home),
            Some("/data/home"),
            Some("/opt/share:relative:/usr/share"),
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/data/home/applications"),
                PathBuf::from("/opt/share/applications"),
                PathBuf::from("/usr/share/applications"),
            ]
        );
    }

    #[test]
    fn deb_desktop_in_usr_share_is_authorized() {
        // Regression: check used to look only under ~/.local and warn
        // even though the deb install in /usr/share authorized fine.
        let root = temp_dir("deb");
        let local = root.join("local/applications");
        let usr = root.join("usr/share/applications");
        let exe = Path::new("/usr/bin/rustshot");
        let expected = write_desktop(&usr, "/usr/bin/rustshot", true);
        assert_eq!(
            find_desktop_auth(&[local, usr], exe),
            DesktopAuth::Authorized(expected)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matching_entry_wins_over_stale_local_one() {
        let root = temp_dir("stale");
        let local = root.join("local/applications");
        let usr = root.join("usr/share/applications");
        write_desktop(&local, "/home/example/.local/bin/rustshot", true);
        let expected = write_desktop(&usr, "/usr/bin/rustshot", true);
        assert_eq!(
            find_desktop_auth(&[local, usr], Path::new("/usr/bin/rustshot")),
            DesktopAuth::Authorized(expected)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mismatch_and_missing_are_distinguished() {
        let root = temp_dir("mismatch");
        let local = root.join("local/applications");
        let path = write_desktop(&local, "/home/example/.local/bin/rustshot", true);
        assert_eq!(
            find_desktop_auth(std::slice::from_ref(&local), Path::new("/usr/bin/rustshot")),
            DesktopAuth::ExecMismatch(path, "/home/example/.local/bin/rustshot gui".to_string())
        );
        // No declaration at all.
        let plain = root.join("plain/applications");
        let path = write_desktop(&plain, "/usr/bin/rustshot", false);
        assert_eq!(
            find_desktop_auth(&[plain], Path::new("/usr/bin/rustshot")),
            DesktopAuth::NoDeclaration(path)
        );
        // Nothing anywhere.
        assert_eq!(
            find_desktop_auth(&[root.join("nope")], Path::new("/usr/bin/rustshot")),
            DesktopAuth::NotFound
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exec_matching_uses_program_token_only() {
        let exe = Path::new("/usr/bin/rustshot");
        assert!(exec_matches_exe("/usr/bin/rustshot gui", exe));
        assert!(exec_matches_exe("\"/usr/bin/rustshot\" gui", exe));
        assert!(!exec_matches_exe("/usr/bin/rustshot-other gui", exe));
        assert!(!exec_matches_exe("rustshot gui", exe));
        // Action-group Exec lines must not leak into the main entry.
        let (declares, exec) = parse_desktop_entry(
            "[Desktop Entry]\nExec=/usr/bin/rustshot gui\n\
             X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2\n\
             [Desktop Action X]\nExec=/bin/false\n",
        );
        assert!(declares);
        assert_eq!(exec.as_deref(), Some("/usr/bin/rustshot gui"));
    }
    #[test]
    fn desktop_template_declares_shortcuts() {
        // The shipped template is the contract with Plasma: main entry
        // Print (region), FullScreenshot Shift+Print, ScreenRecording
        // Meta+Shift+R, CheckUpdate unbound. Every Exec must name the
        // same @EXEC@ binary so KWin authorization covers all of them.
        let template = include_str!("../packaging/rustshot.desktop.in");
        let groups = parse_desktop_groups(template);
        let get = |id: &str| groups.iter().find(|g| g.id == id).unwrap();
        assert_eq!(get("Desktop Entry").shortcuts.as_deref(), Some("Print"));
        assert_eq!(get("Desktop Entry").exec.as_deref(), Some("@EXEC@ gui"));
        assert_eq!(get("RegionScreenshot").shortcuts, None);
        assert_eq!(
            get("FullScreenshot").shortcuts.as_deref(),
            Some("Shift+Print")
        );
        assert_eq!(get("FullScreenshot").exec.as_deref(), Some("@EXEC@ full"));
        assert_eq!(
            get("ScreenRecording").shortcuts.as_deref(),
            Some("Meta+Shift+R")
        );
        assert_eq!(
            get("ScreenRecording").exec.as_deref(),
            Some("@EXEC@ record")
        );
        assert_eq!(get("CheckUpdate").shortcuts, None);
        for group in &groups {
            let exec = group.exec.as_deref().unwrap_or("");
            assert!(
                exec.starts_with("@EXEC@ "),
                "group {} Exec must use @EXEC@: {exec}",
                group.id
            );
        }
    }

    #[test]
    fn shortcut_diagnostics_find_declaration_and_link() {
        let root = temp_dir("shortcuts");
        let data = root.join("share");
        let app_dir = data.join("applications");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(
            app_dir.join("rustshot.desktop"),
            "[Desktop Entry]\nExec=/usr/bin/rustshot gui\nX-KDE-Shortcuts=Print\n\
             [Desktop Action FullScreenshot]\nExec=/usr/bin/rustshot full\n\
             X-KDE-Shortcuts=Shift+Print\n",
        )
        .unwrap();
        let text = std::fs::read_to_string(app_dir.join("rustshot.desktop")).unwrap();
        let groups = parse_desktop_groups(&text);
        assert_eq!(groups[0].shortcuts.as_deref(), Some("Print"));
        assert_eq!(groups[1].id, "FullScreenshot");
        assert_eq!(groups[1].shortcuts.as_deref(), Some("Shift+Print"));

        // No link yet, then the deb/install.sh layout appears.
        assert_eq!(find_kglobalaccel_link(std::slice::from_ref(&app_dir)), None);
        let kg_dir = data.join("kglobalaccel");
        std::fs::create_dir_all(&kg_dir).unwrap();
        std::os::unix::fs::symlink(
            "../applications/rustshot.desktop",
            kg_dir.join("rustshot.desktop"),
        )
        .unwrap();
        assert_eq!(
            find_kglobalaccel_link(std::slice::from_ref(&app_dir)),
            Some(kg_dir.join("rustshot.desktop"))
        );
        // A regular file is not a registration link.
        let root2 = temp_dir("shortcuts-file");
        let app2 = root2.join("share/applications");
        let kg2 = root2.join("share/kglobalaccel");
        std::fs::create_dir_all(&app2).unwrap();
        std::fs::create_dir_all(&kg2).unwrap();
        std::fs::write(kg2.join("rustshot.desktop"), "not a link").unwrap();
        assert_eq!(find_kglobalaccel_link(&[app2]), None);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }
}
