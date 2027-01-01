//! Clipboard output via `wl-copy` (wl-clipboard). The prototype shells out
//! instead of speaking the Wayland data-control protocol itself; wl-copy
//! forks into the background to hold the selection after we exit, which is
//! the standard Wayland clipboard ownership model.
//!
//! Regression note (0.3.7): never pipe wl-copy's stderr and join a drain
//! thread. The forked selection holder inherits the stderr pipe fd, so
//! after the parent exits the pipe stays open in the daemon and
//! `read_to_string` never sees EOF; joining that thread blocked the
//! overlay indefinitely (looked like a crash/freeze) until some later
//! selection replaced the daemon, by which time the clipboard no longer
//! held our image. stderr therefore goes to /dev/null, and the child is
//! put in its own session (setsid) so our exit or a terminal SIGHUP
//! cannot take the selection holder down with us.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

#[derive(Debug)]
pub enum ClipboardError {
    WlCopyMissing,
    Failed(String),
}

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClipboardError::WlCopyMissing => write!(
                f,
                "找不到 wl-copy，無法複製到剪貼簿。請安裝 wl-clipboard 套件，\
                 或改用 Ctrl+S 存檔。"
            ),
            ClipboardError::Failed(msg) => write!(f, "wl-copy 執行失敗：{msg}"),
        }
    }
}

impl std::error::Error for ClipboardError {}

pub fn wl_copy_available() -> bool {
    Command::new("wl-copy")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn copy_png(png_bytes: &[u8]) -> Result<(), ClipboardError> {
    copy_bytes(png_bytes, "image/png")
}

/// Copy plain text (OCR result, saved-file path) via wl-copy.
pub fn copy_text(text: &str) -> Result<(), ClipboardError> {
    copy_bytes(text.as_bytes(), "text/plain;charset=utf-8")
}

fn copy_bytes(bytes: &[u8], mime: &str) -> Result<(), ClipboardError> {
    let mut cmd = Command::new("wl-copy");
    cmd.args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        // Never piped: the forked selection holder would inherit the
        // pipe and a drain-thread join would block forever (see the
        // module regression note). wl-copy's own diagnostics are lost;
        // the exit status below is what we report.
        .stderr(Stdio::null());
    // SAFETY: pre_exec runs in the forked child before exec. setsid is
    // async-signal-safe and only detaches the child into a new session;
    // it touches no Rust state. This keeps the wl-copy selection holder
    // alive across our exit and terminal SIGHUP.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ClipboardError::WlCopyMissing
        } else {
            ClipboardError::Failed(e.to_string())
        }
    })?;
    // Take and explicitly drop stdin after writing so wl-copy sees EOF
    // and forks to hold the selection.
    let write_result = match child.stdin.take() {
        Some(mut stdin) => {
            let result = stdin.write_all(bytes);
            drop(stdin);
            result
        }
        None => Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "wl-copy stdin unavailable",
        )),
    };
    if let Err(e) = write_result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ClipboardError::Failed(e.to_string()));
    }
    // wl-copy forks once it owns the selection; the parent exits
    // promptly. Bound the wait so a stuck wl-copy surfaces as an
    // in-overlay error instead of a frozen overlay. On timeout we kill
    // only the parent we spawned: if it already forked, the daemon
    // holding the selection is a different process and is unaffected
    // (and, thanks to setsid, in its own session).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ClipboardError::Failed(
                        "wl-copy 逾時未回應，已中止；請改用儲存".to_string(),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(ClipboardError::Failed(e.to_string())),
        }
    };
    if status.success() {
        Ok(())
    } else {
        Err(ClipboardError::Failed(format!(
            "wl-copy 結束狀態 {status}；請改用儲存"
        )))
    }
}
