//! Post-save preview card state machine and saved-file relocation.
//!
//! After a save inside the overlay, a lightweight card is shown in the
//! overlay itself (no separate window, no system notification): thumbnail,
//! file name, full path, and size, with actions to move the file, open its
//! folder, or copy the path. The pure logic lives here so it can be unit
//! tested without a GUI; `overlay.rs` only renders and forwards events.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the card stays up before the overlay exits on its own.
/// Hovering the card pauses the countdown.
pub const PREVIEW_TIMEOUT: Duration = Duration::from_secs(8);

/// Upper bound on a single timer step. The save-as dialog blocks the UI
/// thread while it is open; without this cap the first frame after the
/// dialog closes would see a huge dt and expire the card instantly.
const MAX_TICK: Duration = Duration::from_millis(250);

/// What the overlay should do after an event reaches the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewAction {
    /// Keep the card (and the overlay) up.
    Keep,
    /// Close the preview and exit the program.
    CloseAndExit,
}

#[derive(Debug, Clone)]
pub struct PreviewCardState {
    pub path: PathBuf,
    pub size_bytes: u64,
    remaining: Duration,
    /// Last action feedback shown on the card: (text, is_error).
    pub message: Option<(String, bool)>,
}

impl PreviewCardState {
    pub fn new(path: PathBuf, size_bytes: u64) -> Self {
        Self {
            path,
            size_bytes,
            remaining: PREVIEW_TIMEOUT,
            message: None,
        }
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    pub fn remaining(&self) -> Duration {
        self.remaining
    }

    /// Fraction of the timeout left, for the countdown bar (1.0 = full).
    pub fn remaining_fraction(&self) -> f32 {
        (self.remaining.as_secs_f32() / PREVIEW_TIMEOUT.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// Advance the auto-dismiss countdown. Hovering pauses it. Returns
    /// CloseAndExit once the countdown reaches zero.
    pub fn tick(&mut self, dt: Duration, hovered: bool) -> PreviewAction {
        if hovered {
            return PreviewAction::Keep;
        }
        self.remaining = self.remaining.saturating_sub(dt.min(MAX_TICK));
        if self.remaining.is_zero() {
            PreviewAction::CloseAndExit
        } else {
            PreviewAction::Keep
        }
    }

    /// A click anywhere in the overlay: inside the card keeps it up
    /// (buttons handle themselves), anywhere else closes and exits.
    pub fn on_click(&self, inside_card: bool) -> PreviewAction {
        if inside_card {
            PreviewAction::Keep
        } else {
            PreviewAction::CloseAndExit
        }
    }

    pub fn on_escape(&self) -> PreviewAction {
        PreviewAction::CloseAndExit
    }

    pub fn on_close_button(&self) -> PreviewAction {
        PreviewAction::CloseAndExit
    }

    /// Restart the countdown (after an action the user should have time
    /// to read the result).
    pub fn reset_timer(&mut self) {
        self.remaining = PREVIEW_TIMEOUT;
    }

    /// Apply the outcome of a "change location" move. Success updates the
    /// displayed path and restarts the countdown; failure keeps the old
    /// path and shows the error on the card — never pretend it moved.
    pub fn apply_move_result(&mut self, result: Result<PathBuf, String>) {
        match result {
            Ok(new_path) => {
                self.path = new_path;
                self.message = None;
                self.reset_timer();
            }
            Err(e) => {
                self.message = Some((e, true));
                self.reset_timer();
            }
        }
    }

    pub fn set_message(&mut self, text: impl Into<String>, is_error: bool) {
        self.message = Some((text.into(), is_error));
        self.reset_timer();
    }
}

/// Move the saved file to `to`. Refuses to overwrite an existing file
/// (the user picks a different name instead of silently losing data).
/// Creates the destination folder when needed. Falls back to
/// copy+verify+remove when rename cannot cross filesystems.
pub fn move_saved_file(from: &Path, to: &Path) -> Result<PathBuf, String> {
    if from == to {
        return Ok(to.to_path_buf());
    }
    if to.exists() {
        return Err(format!(
            "目標已存在，未覆寫：{}（請換一個檔名或位置）",
            to.display()
        ));
    }
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("無法建立目標資料夾 {}：{e}", parent.display()))?;
        }
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(to.to_path_buf()),
        Err(rename_err) => {
            // Cross-device (EXDEV) or other rename failure: copy, verify
            // the size landed, then remove the original. On any failure
            // remove the partial copy so no half file is left behind.
            let copied = std::fs::copy(from, to)
                .map_err(|e| format!("移動失敗（rename: {rename_err}；copy: {e}）"))?;
            let original_size = std::fs::metadata(from).map(|m| m.len()).unwrap_or(0);
            if copied != original_size {
                let _ = std::fs::remove_file(to);
                return Err(format!(
                    "移動失敗：複製大小不一致（{copied} != {original_size} bytes），原檔保留在 {}",
                    from.display()
                ));
            }
            std::fs::remove_file(from).map_err(|e| {
                format!(
                    "已複製到 {}，但刪除原檔 {} 失敗：{e}",
                    to.display(),
                    from.display()
                )
            })?;
            Ok(to.to_path_buf())
        }
    }
}

/// Human-readable file size for the card (B / KB / MB, one decimal).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> PreviewCardState {
        PreviewCardState::new(PathBuf::from("/tmp/shots/rustshot-1.png"), 2048)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustshot-preview-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn countdown_expires_and_hover_pauses() {
        let mut s = state();
        // Hovered: time does not pass.
        for _ in 0..40 {
            assert_eq!(
                s.tick(Duration::from_millis(250), true),
                PreviewAction::Keep
            );
        }
        assert_eq!(s.remaining(), PREVIEW_TIMEOUT);
        // Not hovered: 8s of 250ms steps expire exactly at the end.
        for _ in 0..31 {
            assert_eq!(
                s.tick(Duration::from_millis(250), false),
                PreviewAction::Keep
            );
        }
        assert_eq!(
            s.tick(Duration::from_millis(250), false),
            PreviewAction::CloseAndExit
        );
    }

    #[test]
    fn huge_dt_is_capped_so_dialog_return_does_not_expire() {
        let mut s = state();
        // A blocking dialog held the UI for a minute; one frame must not
        // eat the whole countdown.
        assert_eq!(s.tick(Duration::from_secs(60), false), PreviewAction::Keep);
        assert!(s.remaining() >= PREVIEW_TIMEOUT - MAX_TICK);
    }

    #[test]
    fn click_outside_closes_click_inside_keeps() {
        let s = state();
        assert_eq!(s.on_click(false), PreviewAction::CloseAndExit);
        assert_eq!(s.on_click(true), PreviewAction::Keep);
        assert_eq!(s.on_escape(), PreviewAction::CloseAndExit);
        assert_eq!(s.on_close_button(), PreviewAction::CloseAndExit);
    }

    #[test]
    fn move_result_updates_path_or_shows_error() {
        let mut s = state();
        s.tick(Duration::from_secs(2), false);
        s.apply_move_result(Ok(PathBuf::from("/tmp/other/rustshot-1.png")));
        assert_eq!(s.path, PathBuf::from("/tmp/other/rustshot-1.png"));
        assert_eq!(s.file_name(), "rustshot-1.png");
        assert_eq!(s.remaining(), PREVIEW_TIMEOUT, "timer resets after move");
        assert!(s.message.is_none());

        s.apply_move_result(Err("目標已存在".to_string()));
        assert_eq!(
            s.path,
            PathBuf::from("/tmp/other/rustshot-1.png"),
            "failed move keeps the real path"
        );
        assert_eq!(s.message, Some(("目標已存在".to_string(), true)));
    }

    #[test]
    fn move_file_across_directories() {
        let dir = temp_dir("move");
        let from = dir.join("a/rustshot-1.png");
        std::fs::create_dir_all(from.parent().unwrap()).unwrap();
        std::fs::write(&from, b"png-bytes").unwrap();
        // Destination folder does not exist yet; it is created.
        let to = dir.join("b/c/rustshot-1.png");
        let landed = move_saved_file(&from, &to).unwrap();
        assert_eq!(landed, to);
        assert!(!from.exists(), "original is gone after move");
        assert_eq!(std::fs::read(&to).unwrap(), b"png-bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_refuses_to_overwrite_existing_target() {
        let dir = temp_dir("no-overwrite");
        let from = dir.join("rustshot-1.png");
        let to = dir.join("existing.png");
        std::fs::write(&from, b"new").unwrap();
        std::fs::write(&to, b"old").unwrap();
        let err = move_saved_file(&from, &to).unwrap_err();
        assert!(err.contains("未覆寫"), "error explains refusal: {err}");
        assert_eq!(std::fs::read(&from).unwrap(), b"new", "original kept");
        assert_eq!(std::fs::read(&to).unwrap(), b"old", "target untouched");
        // Moving onto itself is a no-op success.
        assert_eq!(move_saved_file(&from, &from).unwrap(), from);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_size_units() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
    }
}
