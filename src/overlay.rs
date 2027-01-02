//! Fullscreen overlay with a Spectacle-style layout, clean-room:
//!
//! - floating icon toolbar centered at the top (undo/redo, annotation
//!   tools, delete, settings),
//! - cyan selection rectangle with eight circular resize handles, dimmed
//!   area outside, drag inside to move, arrow keys to nudge,
//! - action bar attached below the selection (size, accept, cancel, save,
//!   save-as, copy, extract text, export), flipping above when needed,
//! - bottom-right bar (new screenshot / new recording / options).
//!
//! Only the layout and workflow follow common desktop habits; every icon
//! is drawn with egui painter primitives in this file — no third-party
//! icon assets are bundled or copied. A system CJK font is loaded at
//! runtime when present so labels can be Chinese and text annotations can
//! be rasterized; otherwise labels fall back to English and the text tool
//! is disabled rather than showing tofu.
//!
//! Recording (bottom-right "new recording") hands off to a separate
//! `rustshot record` process: portal ScreenCast source picker, then a
//! floating control window while GStreamer encodes (audio optional,
//! audio). OCR shells out to a system `tesseract` when installed, and
//! CJK IME composition in the text tool needs on-device verification.

use std::time::{Duration, Instant};

use eframe::egui;

use crate::annotation::{AnnotationStack, Shape};
use crate::capture::{self, CaptureOptions};
use crate::clipboard;
use crate::geometry::{
    action_bar_pos, display_to_image, fit_rect, hit_handle, image_to_display, move_rect_clamped,
    resize_rect, Handle, PointF, RectF, ALL_HANDLES,
};
use crate::image::Image;

const ACCENT: egui::Color32 = egui::Color32::from_rgb(43, 179, 240);
fn panel_color() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(24, 26, 30, 238)
}
fn panel_border() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36)
}
fn hover_bg() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 28)
}
fn selected_bg() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(43, 179, 240, 84)
}
const ICON_COLOR: egui::Color32 = egui::Color32::WHITE;
const DIM_TEXT: egui::Color32 = egui::Color32::from_rgb(190, 196, 204);
const BTN: f32 = 38.0;
const BAR_H: f32 = 46.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Pen,
    Highlighter,
    Line,
    Arrow,
    Rect,
    Ellipse,
    Pixelate,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    ActiveScreen,
    Workspace,
    ActiveWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Export,
    NewShot,
    NewRecord,
    Options,
    Settings,
}

enum DragState {
    None,
    Selecting {
        start: PointF,
        current: PointF,
    },
    Moving {
        start: PointF,
        orig: RectF,
    },
    Resizing {
        handle: Handle,
        orig: RectF,
    },
    Annotating {
        start: PointF,
        current: PointF,
        points: Vec<PointF>,
    },
}

struct TextEditState {
    pos: PointF, // image pixels, top-left
    text: String,
    focus: bool,
}

const PALETTE: [([u8; 4], &str, &str); 7] = [
    ([255, 59, 48, 255], "紅", "Red"),
    ([255, 149, 0, 255], "橘", "Orange"),
    ([255, 204, 0, 255], "黃", "Yellow"),
    ([52, 199, 89, 255], "綠", "Green"),
    ([0, 122, 255, 255], "藍", "Blue"),
    ([255, 255, 255, 255], "白", "White"),
    ([0, 0, 0, 255], "黑", "Black"),
];

pub struct OverlayApp {
    image: Image,
    texture: egui::TextureHandle,
    tool: Tool,
    color: [u8; 4],
    thickness: f32,
    selection: Option<RectF>,
    drag: DragState,
    annotations: AnnotationStack,
    status: String,
    status_is_error: bool,
    cjk: bool,
    /// CJK font file (for text-annotation rasterization). Only the
    /// path is kept: the font bytes are moved into egui at startup
    /// and re-read lazily (once, cached) only if a text annotation
    /// is actually exported. Keeping a second copy resident cost
    /// ~19 MB for NotoSansCJK-Regular.ttc on every screenshot.
    font_path: Option<std::path::PathBuf>,
    font_cache: std::sync::OnceLock<Vec<u8>>,
    tesseract: bool,
    menu: Option<Menu>,
    include_cursor: bool,
    record_system_audio: bool,
    record_microphone: bool,
    record_fps: u32,
    record_quality: String,
    record_max_height: u32,
    record_encoder: String,
    record_low_mode: bool,
    delay_secs: u32,
    mode: CaptureMode,
    pending_capture: Option<(CaptureMode, Instant, bool)>,
    text_edit: Option<TextEditState>,
    ocr_result: Option<String>,
    // Measured bar sizes from the previous frame (for centering/clamping).
    toolbar_size: egui::Vec2,
    action_size: egui::Vec2,
    bottom_size: egui::Vec2,
    // Bar/menu rects from the previous frame: canvas drags starting inside
    // them are ignored so clicking a button never starts a selection.
    prev_ui_rects: Vec<egui::Rect>,
    ui_rects: Vec<egui::Rect>,
    finished: bool,
    // Resolved once at startup (XDG Pictures screenshots subfolder).
    save_dir: std::path::PathBuf,
    record_dir: std::path::PathBuf,
    // Recording availability probed on a background thread, but only
    // once the user shows recording intent (bottom-bar hover or the
    // record button): gst-inspect loads the whole GStreamer registry,
    // and most screenshots never record. Probing at startup spent
    // that CPU/IO on every PrintScreen.
    record_rx: Option<std::sync::mpsc::Receiver<crate::record::RecordAvailability>>,
    record_probe_started: bool,
    record_availability: Option<crate::record::RecordAvailability>,
    // Self-update: background/manual check result channel + banner text.
    update_rx: Option<std::sync::mpsc::Receiver<Result<crate::update::Release, String>>>,
    update_banner: Option<String>,
    update_status: String,
    checking_update: bool,
    // Post-save preview card (in-overlay, no separate window): shown
    // after a successful save instead of exiting immediately.
    save_preview: Option<SavePreview>,
    preview_rect: Option<egui::Rect>,
    preview_size: egui::Vec2,
}

/// State for the post-save preview card: pure state machine plus the
/// thumbnail texture.
struct SavePreview {
    state: crate::preview::PreviewCardState,
    texture: egui::TextureHandle,
    thumb_size: egui::Vec2,
}

fn find_cjk_font_path() -> Option<std::path::PathBuf> {
    // Fast path: distro-standard locations, checked with stat
    // instead of recursively walking every font directory on the
    // overlay startup path. Recursive scan below remains the
    // fallback for unusual installs.
    const KNOWN: &[&str] = &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJKtc-Regular.otf",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/wqy-zenhei/wqy-zenhei.ttc",
    ];
    for path in KNOWN {
        let path = std::path::Path::new(path);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    fn scan(dir: &std::path::Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                scan(&path, depth - 1, out);
            } else {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if (name.contains("cjk") || name.contains("wqy") || name.contains("notosans"))
                    && (name.ends_with(".ttf") || name.ends_with(".otf") || name.ends_with(".ttc"))
                {
                    out.push(path);
                }
            }
        }
    }
    let mut candidates = Vec::new();
    scan(std::path::Path::new("/usr/share/fonts"), 3, &mut candidates);
    scan(
        std::path::Path::new("/usr/local/share/fonts"),
        3,
        &mut candidates,
    );
    if let Some(home) = std::env::var_os("HOME") {
        scan(
            &std::path::Path::new(&home).join(".local/share/fonts"),
            3,
            &mut candidates,
        );
    }
    candidates.sort_by_key(|p| {
        let n = p.to_string_lossy().to_lowercase();
        let rank = if n.contains("cjk") && (n.contains("tc") || n.contains("sc")) {
            0
        } else if n.contains("cjk") {
            1
        } else if n.contains("wqy") {
            2
        } else {
            3
        };
        (rank, n)
    });
    candidates.into_iter().next()
}

/// Load the system CJK font into an egui context when present
/// (shared with the recording control window).
pub(crate) fn apply_cjk_font(ctx: &egui::Context) {
    if let Some(bytes) = find_cjk_font_path().and_then(|p| std::fs::read(p).ok()) {
        load_cjk_font(ctx, bytes);
    }
}

fn load_cjk_font(ctx: &egui::Context, bytes: Vec<u8>) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".to_owned(),
        // Move, not copy: the old to_vec() kept two copies of a
        // ~19 MB TTC resident for the whole overlay session.
        egui::FontData::from_owned(bytes).into(),
    );
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.push("cjk".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn spawn_record_probe() -> std::sync::mpsc::Receiver<crate::record::RecordAvailability> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::record::detect_availability());
    });
    rx
}

/// Background update check at most once per 24h. The timestamp is
/// written when the check is attempted so a broken channel does not
/// retry on every launch.
fn spawn_periodic_update_check(
    cfg: &crate::config::Config,
) -> Option<std::sync::mpsc::Receiver<Result<crate::update::Release, String>>> {
    if !crate::update::check_due(cfg.last_update_check, crate::update::now_unix()) {
        return None;
    }
    let (repo, _) = crate::update::resolve_repo(
        std::env::var("RUSTSHOT_UPDATE_REPO").ok().as_deref(),
        cfg.update_repo.as_deref(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = crate::update::fetch_latest(&repo);
        let _ = crate::config::save_last_update_check(crate::update::now_unix());
        let _ = tx.send(result);
    });
    Some(rx)
}

impl OverlayApp {
    fn new(cc: &eframe::CreationContext<'_>, image: Image) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let font_path = find_cjk_font_path();
        let cjk = font_path.is_some();
        if let Some(bytes) = font_path.as_ref().and_then(|p| std::fs::read(p).ok()) {
            load_cjk_font(&cc.egui_ctx, bytes);
        }
        // Config was loaded 4x here (3 toggles + update check),
        // each re-reading and re-parsing the file.
        let cfg = crate::config::load();
        let color_image = egui::ColorImage::from_rgba_unmultiplied(
            [image.width as usize, image.height as usize],
            &image.rgba,
        );
        let texture =
            cc.egui_ctx
                .load_texture("frozen-frame", color_image, egui::TextureOptions::LINEAR);
        Self {
            image,
            texture,
            tool: Tool::Select,
            color: PALETTE[0].0,
            thickness: 3.0,
            selection: None,
            drag: DragState::None,
            annotations: AnnotationStack::new(),
            status: String::new(),
            status_is_error: false,
            cjk,
            font_path,
            font_cache: std::sync::OnceLock::new(),
            tesseract: crate::record::command_available("tesseract"),
            menu: None,
            include_cursor: false,
            record_system_audio: cfg.system_audio(),
            record_microphone: cfg.microphone(),
            record_fps: cfg.record_fps(),
            record_quality: cfg.record_quality().to_string(),
            record_max_height: cfg.record_max_height(),
            record_encoder: cfg.record_encoder().to_string(),
            record_low_mode: cfg.low_mode(),
            delay_secs: 0,
            mode: CaptureMode::ActiveScreen,
            pending_capture: None,
            text_edit: None,
            ocr_result: None,
            toolbar_size: egui::vec2(620.0, BAR_H),
            action_size: egui::vec2(760.0, BAR_H),
            bottom_size: egui::vec2(430.0, BAR_H),
            prev_ui_rects: Vec::new(),
            ui_rects: Vec::new(),
            finished: false,
            save_dir: crate::savepath::default_save_dir(),
            record_dir: crate::savepath::default_record_dir(),
            record_rx: None,
            record_probe_started: false,
            record_availability: None,
            update_rx: spawn_periodic_update_check(&cfg),
            update_banner: None,
            update_status: String::new(),
            checking_update: false,
            save_preview: None,
            preview_rect: None,
            preview_size: egui::vec2(380.0, 190.0),
        }
    }

    fn label<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.cjk {
            zh
        } else {
            en
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = msg.into();
        self.status_is_error = is_error;
    }

    fn image_bounds(&self) -> RectF {
        RectF::new(0.0, 0.0, self.image.width as f32, self.image.height as f32)
    }

    /// Clamped selection in image pixels, if a usable one exists.
    fn selection_pixel_rect(&self) -> Option<crate::geometry::PixelRect> {
        match self.selection {
            Some(sel) if sel.w >= 2.0 && sel.h >= 2.0 => sel
                .to_pixel_rect()
                .clamped_to_image(self.image.width, self.image.height),
            _ => None,
        }
    }

    /// Render the final export: crop to selection (or full frame), then
    /// rasterize annotations on top.
    fn export_image(&self) -> Result<Image, String> {
        let (mut out, ox, oy) = match self.selection {
            Some(sel) if sel.w >= 2.0 && sel.h >= 2.0 => {
                let px = sel.to_pixel_rect();
                // Annotation offset must use the CLAMPED origin:
                // a selection hanging off the left/top edge crops
                // from 0, not from the negative px.x/px.y.
                let clamped = px
                    .clamped_to_image(self.image.width, self.image.height)
                    .ok_or_else(|| "選區超出畫面範圍".to_string())?;
                let cropped = self
                    .image
                    .crop(clamped)
                    .ok_or_else(|| "選區超出畫面範圍".to_string())?;
                (cropped, -(clamped.x as f32), -(clamped.y as f32))
            }
            _ => (self.image.clone(), 0.0, 0.0),
        };
        // Font bytes only when a text shape exists (lazy, cached).
        let font_bytes: Option<&[u8]> =
            if self.annotations.shapes().iter().any(|s| matches!(s, Shape::Text { .. })) {
                let bytes = self.font_cache.get_or_init(|| {
                    self.font_path
                        .as_ref()
                        .and_then(|p| std::fs::read(p).ok())
                        .unwrap_or_default()
                });
                (!bytes.is_empty()).then_some(bytes.as_slice())
            } else {
                None
            };
        self.annotations.rasterize(&mut out, ox, oy, font_bytes);
        Ok(out)
    }

    fn export_png(&self) -> Result<Vec<u8>, String> {
        // Panic safety net: a copy/save press must never take the
        // overlay down with it (0.3.5 copy crash report). Any
        // unexpected panic in crop/rasterize/encode becomes an
        // in-overlay error and the selection stays usable.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.annotations.is_empty() {
                // No rasterization needed: encode straight from the
                // frozen frame / selection rows instead of cloning
                // up to a full frame first.
                match self.selection_pixel_rect() {
                    Some(rect) => self.image.encode_png_region(rect),
                    None if self.selection.is_some_and(|sel| sel.w >= 2.0 && sel.h >= 2.0) => {
                        return Err("選區超出畫面範圍".to_string());
                    }
                    None => self.image.encode_png(),
                }
                .map_err(|e| e.to_string())
            } else {
                self.export_image()
                    .and_then(|img| img.encode_png().map_err(|e| e.to_string()))
            }
        }));
        match result {
            Ok(inner) => inner,
            Err(_) => Err("匯出影像失敗（內部錯誤），選區保留；請改用儲存或重新框選".to_string()),
        }
    }

    fn close(&mut self, ctx: &egui::Context) {
        self.finished = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn do_copy(&mut self, ctx: &egui::Context) {
        match self
            .export_png()
            .and_then(|png| clipboard::copy_png(&png).map_err(|e| e.to_string()))
        {
            Ok(()) => self.close(ctx),
            Err(e) => self.set_status(e, true),
        }
    }

    fn save_to(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.write_export(path).map(|_| ())
    }

    /// Write the export PNG to `path`, returning a thumbnail of the
    /// exported image (for the preview card) and the byte size.
    /// Unannotated exports encode from the frozen frame directly and
    /// sample the thumbnail from the selection: no full-frame clone.
    fn write_export(&self, path: &std::path::Path) -> Result<(Image, u64), String> {
        let (thumb, png) = if self.annotations.is_empty() {
            match self.selection_pixel_rect() {
                Some(rect) => (
                    self.image.thumbnail_region(rect, 320, 180),
                    self.image
                        .encode_png_region(rect)
                        .map_err(|e| e.to_string())?,
                ),
                None if self.selection.is_some_and(|sel| sel.w >= 2.0 && sel.h >= 2.0) => {
                    return Err("選區超出畫面範圍".to_string());
                }
                None => (
                    self.image.thumbnail(320, 180),
                    self.image.encode_png().map_err(|e| e.to_string())?,
                ),
            }
        } else {
            let image = self.export_image()?;
            let png = image.encode_png().map_err(|e| e.to_string())?;
            (image.thumbnail(320, 180), png)
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let size = png.len() as u64;
        std::fs::write(path, png).map_err(|e| e.to_string())?;
        Ok((thumb, size))
    }

    /// After a successful save: show the lightweight preview card inside
    /// the overlay (thumbnail, file name, full path, size, move/open/
    /// copy-path actions) instead of exiting. Clicking elsewhere, Esc,
    /// the card's X, or the 8s countdown (paused on hover) exits.
    fn show_save_preview(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        thumb: &Image,
        size_bytes: u64,
    ) {
        let thumb_size = egui::vec2(thumb.width as f32, thumb.height as f32);
        let color_image = egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width as usize, thumb.height as usize],
            &thumb.rgba,
        );
        let texture = ctx.load_texture(
            "save-preview-thumb",
            color_image,
            egui::TextureOptions::LINEAR,
        );
        self.menu = None;
        self.set_status("", false);
        self.preview_rect = None;
        self.save_preview = Some(SavePreview {
            state: crate::preview::PreviewCardState::new(path, size_bytes),
            texture,
            thumb_size,
        });
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn do_save(&mut self, ctx: &egui::Context) {
        let path = self.save_dir.join(crate::savepath::default_filename());
        match self.write_export(&path) {
            Ok((image, size)) => {
                eprintln!("saved: {}", path.display());
                self.show_save_preview(ctx, path, &image, size);
            }
            Err(e) => self.set_status(e, true),
        }
    }

    fn do_save_as(&mut self, ctx: &egui::Context) {
        // Start the dialog in the default screenshots folder.
        let _ = std::fs::create_dir_all(&self.save_dir);
        let default = self.save_dir.join(crate::savepath::default_filename());
        let picked = pick_save_path(&default);
        match picked {
            Ok(Some(path)) => match self.write_export(&path) {
                Ok((image, size)) => {
                    eprintln!("saved: {}", path.display());
                    self.show_save_preview(ctx, path, &image, size);
                }
                Err(e) => self.set_status(e, true),
            },
            Ok(None) => self.set_status(self.label("已取消另存為", "Save-as cancelled"), false),
            Err(e) => self.set_status(e, true),
        }
    }

    fn do_export_open_editor(&mut self) {
        let path = std::env::temp_dir().join(format!("rustshot-export-{}.png", std::process::id()));
        match self.save_to(&path) {
            Ok(()) => match std::process::Command::new("xdg-open").arg(&path).spawn() {
                Ok(_) => self.set_status(
                    format!(
                        "{} {}",
                        self.label("已用預設編輯器開啟", "Opened in default editor:"),
                        path.display()
                    ),
                    false,
                ),
                Err(e) => self.set_status(format!("xdg-open 失敗：{e}"), true),
            },
            Err(e) => self.set_status(e, true),
        }
    }

    fn do_ocr(&mut self) {
        if !self.tesseract {
            self.set_status(
                self.label(
                    "未安裝 tesseract，無法取出文字（sudo apt install tesseract-ocr tesseract-ocr-chi-tra）",
                    "tesseract not installed; cannot extract text",
                ),
                true,
            );
            return;
        }
        let path = std::env::temp_dir().join(format!("rustshot-ocr-{}.png", std::process::id()));
        if let Err(e) = self.save_to(&path) {
            self.set_status(e, true);
            return;
        }
        let run = |langs: &str| {
            std::process::Command::new("tesseract")
                .arg(&path)
                .arg("stdout")
                .args(["-l", langs])
                .output()
        };
        let (output, fell_back) = match run("chi_tra+eng") {
            Ok(o) if o.status.success() => (Ok(o), false),
            _ => (run("eng"), true),
        };
        let _ = std::fs::remove_file(&path);
        match output {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if text.is_empty() {
                    self.set_status(
                        self.label("取出文字：沒有辨識到文字", "OCR: no text recognized"),
                        false,
                    );
                    return;
                }
                match clipboard::copy_text(&text) {
                    Ok(()) => self.set_status(
                        if fell_back {
                            self.label(
                                "已複製辨識文字（缺 chi_tra 語言包，只用 eng 辨識）",
                                "OCR text copied (eng only, chi_tra missing)",
                            )
                        } else {
                            self.label("已複製辨識文字", "OCR text copied")
                        },
                        false,
                    ),
                    Err(e) => self.set_status(e.to_string(), true),
                }
                self.ocr_result = Some(text);
            }
            Ok(o) => self.set_status(
                format!(
                    "tesseract 失敗：{}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
                true,
            ),
            Err(e) => self.set_status(format!("tesseract 執行失敗：{e}"), true),
        }
    }

    fn ensure_record_probe(&mut self) {
        if !self.record_probe_started {
            self.record_probe_started = true;
            self.record_rx = Some(spawn_record_probe());
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.record_rx {
            match rx.try_recv() {
                Ok(availability) => {
                    self.record_availability = Some(availability);
                    self.record_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(500));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.record_rx = None;
                }
            }
        }
        if let Some(rx) = &self.update_rx {
            match rx.try_recv() {
                Ok(Ok(release)) => {
                    self.checking_update = false;
                    self.update_rx = None;
                    if crate::update::is_newer(&release.version) {
                        let msg = format!(
                            "有新版本 {}（目前 {}），執行 rustshot update 更新",
                            release.tag,
                            crate::update::CURRENT_VERSION
                        );
                        self.update_banner = Some(msg.clone());
                        self.update_status = msg;
                    } else {
                        self.update_status = format!(
                            "已是最新版（目前 {}，最新 {}）",
                            crate::update::CURRENT_VERSION,
                            release.tag
                        );
                    }
                }
                Ok(Err(e)) => {
                    self.checking_update = false;
                    self.update_rx = None;
                    self.update_status = format!("檢查更新失敗：{e}");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(500));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.checking_update = false;
                    self.update_rx = None;
                }
            }
        }
    }

    fn start_manual_update_check(&mut self) {
        if self.checking_update {
            return;
        }
        let cfg = crate::config::load();
        let (repo, _) = crate::update::resolve_repo(
            std::env::var("RUSTSHOT_UPDATE_REPO").ok().as_deref(),
            cfg.update_repo.as_deref(),
        );
        self.checking_update = true;
        self.update_status = "檢查更新中…".to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = crate::update::fetch_latest(&repo);
            let _ = crate::config::save_last_update_check(crate::update::now_unix());
            let _ = tx.send(result);
        });
        self.update_rx = Some(rx);
    }

    /// Hand off to a detached `rustshot record` process (portal picker
    /// + control window) and close the overlay so it is not recorded.
    fn start_recording(&mut self, ctx: &egui::Context, types: u32) {
        self.menu = None;
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                self.set_status(format!("找不到自己的執行檔：{e}"), true);
                return;
            }
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        match std::process::Command::new(exe)
            .args(["record", "--types", &types.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(_) => self.close(ctx),
            Err(e) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                self.set_status(format!("啟動錄影程序失敗：{e}"), true);
            }
        }
    }

    /// Queue a recapture: hide the overlay first so it is not in the shot,
    /// wait out the configured delay, then capture and show again.
    fn queue_capture(&mut self, ctx: &egui::Context, mode: CaptureMode, clear: bool) {
        self.menu = None;
        self.mode = mode;
        let wait = Duration::from_millis(180) + Duration::from_secs(self.delay_secs as u64);
        self.pending_capture = Some((mode, Instant::now() + wait, clear));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        ctx.request_repaint_after(wait);
    }

    fn poll_pending_capture(&mut self, ctx: &egui::Context) {
        let Some((mode, at, clear)) = self.pending_capture else {
            return;
        };
        if Instant::now() < at {
            ctx.request_repaint_after(at - Instant::now());
            return;
        }
        self.pending_capture = None;
        let opts = CaptureOptions {
            include_cursor: self.include_cursor,
            native_resolution: true,
        };
        let result = match mode {
            CaptureMode::ActiveScreen => capture::capture_active_screen(opts),
            CaptureMode::Workspace => capture::capture_workspace(opts),
            CaptureMode::ActiveWindow => capture::capture_active_window(opts),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        match result {
            Ok(frame) => {
                self.image = frame.image;
                let color_image = egui::ColorImage::from_rgba_unmultiplied(
                    [self.image.width as usize, self.image.height as usize],
                    &self.image.rgba,
                );
                self.texture =
                    ctx.load_texture("frozen-frame", color_image, egui::TextureOptions::LINEAR);
                if clear {
                    self.annotations.clear();
                    self.text_edit = None;
                    self.selection = match mode {
                        CaptureMode::ActiveScreen => None,
                        // Full-frame modes start with the whole image
                        // selected so the action bar is immediately usable.
                        _ => Some(self.image_bounds()),
                    };
                } else if let Some(sel) = self.selection {
                    self.selection = sel.clamped_to(self.image_bounds());
                }
                self.set_status("", false);
            }
            Err(e) => self.set_status(e.to_string(), true),
        }
    }

    fn finish_current_shape(&mut self) {
        if let DragState::Annotating {
            start,
            current,
            points,
        } = std::mem::replace(&mut self.drag, DragState::None)
        {
            let rect = RectF::from_corners(start, current);
            let shape = match self.tool {
                Tool::Rect if rect.w >= 2.0 && rect.h >= 2.0 => Some(Shape::Rect {
                    rect,
                    color: self.color,
                    width: self.thickness,
                }),
                Tool::Ellipse if rect.w >= 2.0 && rect.h >= 2.0 => Some(Shape::Ellipse {
                    rect,
                    color: self.color,
                    width: self.thickness,
                }),
                Tool::Line => Some(Shape::Line {
                    from: start,
                    to: current,
                    color: self.color,
                    width: self.thickness,
                }),
                Tool::Arrow => Some(Shape::Arrow {
                    from: start,
                    to: current,
                    color: self.color,
                    width: self.thickness,
                }),
                Tool::Pen if !points.is_empty() => Some(Shape::Pen {
                    points,
                    color: self.color,
                    width: self.thickness,
                }),
                Tool::Highlighter if !points.is_empty() => {
                    let mut color = self.color;
                    color[3] = 110;
                    Some(Shape::Highlighter {
                        points,
                        color,
                        width: (self.thickness * 5.0).max(12.0),
                    })
                }
                Tool::Pixelate if rect.w >= 4.0 && rect.h >= 4.0 => {
                    Some(Shape::Pixelate { rect, block: 14 })
                }
                _ => None,
            };
            if let Some(shape) = shape {
                self.annotations.push(shape);
            }
        }
    }

    fn commit_text_edit(&mut self) {
        if let Some(edit) = self.text_edit.take() {
            let text = edit.text.trim().to_string();
            if !text.is_empty() {
                self.annotations.push(Shape::Text {
                    pos: edit.pos,
                    text,
                    color: self.color,
                    size: self.text_size(),
                });
            }
        }
    }

    fn text_size(&self) -> f32 {
        (self.thickness * 7.0).clamp(18.0, 72.0)
    }
}

/// Save-as dialog: kdialog first (KDE), zenity fallback, clear error when
/// neither exists. Ok(None) means the user cancelled.
fn pick_save_path(default: &std::path::Path) -> Result<Option<std::path::PathBuf>, String> {
    let dir = default
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    if crate::record::command_available("kdialog") {
        let out = std::process::Command::new("kdialog")
            .arg("--getsavefilename")
            .arg(default)
            .arg("PNG (*.png)")
            .output()
            .map_err(|e| format!("kdialog 執行失敗：{e}"))?;
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Ok(Some(std::path::PathBuf::from(path)));
            }
        }
        return Ok(None);
    }
    if crate::record::command_available("zenity") {
        let out = std::process::Command::new("zenity")
            .args(["--file-selection", "--save", "--confirm-overwrite"])
            .arg(format!("--filename={}", default.display()))
            .arg(format!("--title={}", "另存為"))
            .current_dir(&dir)
            .output()
            .map_err(|e| format!("zenity 執行失敗：{e}"))?;
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Ok(Some(std::path::PathBuf::from(path)));
            }
        }
        return Ok(None);
    }
    Err(
        "找不到 kdialog 或 zenity，無法開啟另存為對話框；請改用「儲存」存到預設截圖資料夾"
            .to_string(),
    )
}

// ---------------------------------------------------------------------------
// Self-drawn icons (egui painter primitives only, no bundled assets)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Icon {
    Undo,
    Redo,
    Select,
    Pen,
    Highlighter,
    Line,
    Arrow,
    Rect,
    Ellipse,
    Pixelate,
    Text,
    Trash,
    Settings,
    Check,
    Cancel,
    Save,
    SaveAs,
    Copy,
    Ocr,
    Export,
    Camera,
    Video,
    Options,
    ChevronDown,
}

fn arc_points(center: egui::Pos2, radius: f32, from: f32, to: f32) -> Vec<egui::Pos2> {
    let steps = 24;
    (0..=steps)
        .map(|i| {
            let t = from + (to - from) * i as f32 / steps as f32;
            egui::pos2(center.x + radius * t.cos(), center.y + radius * t.sin())
        })
        .collect()
}

fn draw_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, color: egui::Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) / 2.0; // half-size
    let stroke = egui::Stroke::new(1.8_f32, color);
    let thin = egui::Stroke::new(1.4_f32, color);
    let p = |dx: f32, dy: f32| egui::pos2(c.x + dx * s, c.y + dy * s);
    match icon {
        Icon::Undo | Icon::Redo => {
            let flip = if icon == Icon::Undo { 1.0 } else { -1.0 };
            // Open arc plus arrowhead at the open end.
            let pts: Vec<egui::Pos2> = arc_points(c, 0.62 * s, -0.4, 3.6)
                .into_iter()
                .map(|q| egui::pos2(c.x + flip * (q.x - c.x), q.y))
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
            let tip = p(-0.62 * flip, -0.28);
            painter.line_segment([tip, p(-0.95 * flip, -0.62)], stroke);
            painter.line_segment([tip, p(-0.28 * flip, -0.66)], stroke);
        }
        Icon::Select => {
            // Crop corners.
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                painter.line_segment([p(0.72 * sx, 0.25 * sy), p(0.72 * sx, 0.72 * sy)], stroke);
                painter.line_segment([p(0.25 * sx, 0.72 * sy), p(0.72 * sx, 0.72 * sy)], stroke);
            }
        }
        Icon::Pen => {
            painter.line_segment(
                [p(-0.65, 0.65), p(0.45, -0.45)],
                egui::Stroke::new(3.2_f32, color),
            );
            painter.add(egui::Shape::convex_polygon(
                vec![p(-0.78, 0.78), p(-0.42, 0.62), p(-0.62, 0.42)],
                color,
                egui::Stroke::NONE,
            ));
            painter.line_segment([p(0.45, -0.45), p(0.68, -0.68)], stroke);
        }
        Icon::Highlighter => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    p(-0.15, -0.75),
                    p(0.55, -0.75),
                    p(0.15, 0.35),
                    p(-0.45, 0.35),
                ],
                color,
                egui::Stroke::NONE,
            ));
            painter.line_segment(
                [p(-0.7, 0.72), p(0.35, 0.72)],
                egui::Stroke::new(3.0_f32, color),
            );
        }
        Icon::Line => {
            painter.line_segment([p(-0.7, 0.7), p(0.7, -0.7)], stroke);
            painter.circle_filled(p(-0.7, 0.7), 2.2, color);
            painter.circle_filled(p(0.7, -0.7), 2.2, color);
        }
        Icon::Arrow => {
            painter.line_segment([p(-0.7, 0.7), p(0.62, -0.62)], stroke);
            painter.line_segment([p(0.62, -0.62), p(0.05, -0.62)], stroke);
            painter.line_segment([p(0.62, -0.62), p(0.62, -0.05)], stroke);
        }
        Icon::Rect => {
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.72, -0.55), p(0.72, 0.55)),
                1.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        Icon::Ellipse => {
            let pts: Vec<egui::Pos2> = (0..=40)
                .map(|i| {
                    let t = i as f32 / 40.0 * std::f32::consts::TAU;
                    p(0.75 * t.cos(), 0.55 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
        Icon::Pixelate => {
            let cell = 0.44;
            for row in 0..3 {
                for col in 0..3 {
                    let alpha = [255u8, 150, 210, 120, 255, 90, 190, 110, 240][row * 3 + col];
                    let fill = egui::Color32::from_rgba_unmultiplied(
                        color.r(),
                        color.g(),
                        color.b(),
                        alpha,
                    );
                    let min = p(-0.66 + col as f32 * cell, -0.66 + row as f32 * cell);
                    painter.rect_filled(
                        egui::Rect::from_min_size(min, egui::vec2(cell * s - 1.5, cell * s - 1.5)),
                        1.0,
                        fill,
                    );
                }
            }
        }
        Icon::Text => {
            painter.line_segment(
                [p(-0.55, -0.65), p(0.55, -0.65)],
                egui::Stroke::new(2.6_f32, color),
            );
            painter.line_segment(
                [p(0.0, -0.65), p(0.0, 0.7)],
                egui::Stroke::new(2.6_f32, color),
            );
        }
        Icon::Trash => {
            painter.line_segment([p(-0.62, -0.55), p(0.62, -0.55)], stroke);
            painter.line_segment([p(-0.25, -0.55), p(-0.25, -0.78)], stroke);
            painter.line_segment([p(0.25, -0.55), p(0.25, -0.78)], stroke);
            painter.line_segment([p(-0.25, -0.78), p(0.25, -0.78)], stroke);
            painter.add(egui::Shape::line(
                vec![p(-0.48, -0.4), p(-0.38, 0.75), p(0.38, 0.75), p(0.48, -0.4)],
                stroke,
            ));
            painter.line_segment([p(-0.15, -0.15), p(-0.12, 0.5)], thin);
            painter.line_segment([p(0.15, -0.15), p(0.12, 0.5)], thin);
        }
        Icon::Settings => {
            painter.circle_stroke(c, 0.34 * s, stroke);
            for i in 0..8 {
                let t = i as f32 / 8.0 * std::f32::consts::TAU;
                painter.line_segment(
                    [
                        egui::pos2(c.x + 0.52 * s * t.cos(), c.y + 0.52 * s * t.sin()),
                        egui::pos2(c.x + 0.78 * s * t.cos(), c.y + 0.78 * s * t.sin()),
                    ],
                    egui::Stroke::new(2.6_f32, color),
                );
            }
        }
        Icon::Check => {
            painter.add(egui::Shape::line(
                vec![p(-0.7, 0.05), p(-0.2, 0.6), p(0.75, -0.6)],
                egui::Stroke::new(2.6_f32, color),
            ));
        }
        Icon::Cancel => {
            painter.circle_stroke(c, 0.68 * s, stroke);
            painter.line_segment([p(-0.48, 0.48), p(0.48, -0.48)], stroke);
        }
        Icon::Save | Icon::SaveAs => {
            painter.add(egui::Shape::line(
                vec![
                    p(-0.65, -0.75),
                    p(0.35, -0.75),
                    p(0.65, -0.45),
                    p(0.65, 0.75),
                    p(-0.65, 0.75),
                    p(-0.65, -0.75),
                ],
                stroke,
            ));
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.35, -0.75), p(0.35, -0.15)),
                0.0,
                thin,
                egui::StrokeKind::Middle,
            );
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.4, 0.15), p(0.4, 0.75)),
                0.0,
                thin,
                egui::StrokeKind::Middle,
            );
            if icon == Icon::SaveAs {
                painter.line_segment(
                    [p(0.25, 0.95), p(0.95, 0.25)],
                    egui::Stroke::new(2.6_f32, color),
                );
            }
        }
        Icon::Copy => {
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.35, -0.75), p(0.7, 0.35)),
                2.0,
                thin,
                egui::StrokeKind::Middle,
            );
            painter.rect_filled(
                egui::Rect::from_min_max(p(-0.7, -0.35), p(0.35, 0.75)),
                2.0,
                panel_color(),
            );
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.7, -0.35), p(0.35, 0.75)),
                2.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        Icon::Ocr => {
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.6, -0.78), p(0.45, 0.78)),
                2.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            for (i, w) in [0.75f32, 0.55, 0.65].iter().enumerate() {
                let y = -0.4 + i as f32 * 0.38;
                painter.line_segment([p(-0.38, y), p(-0.38 + w, y)], thin);
            }
            painter.circle_stroke(p(0.45, 0.45), 0.3 * s, stroke);
            painter.line_segment([p(0.66, 0.66), p(0.9, 0.9)], stroke);
        }
        Icon::Export => {
            painter.add(egui::Shape::line(
                vec![p(-0.7, 0.1), p(-0.7, 0.75), p(0.7, 0.75), p(0.7, 0.1)],
                stroke,
            ));
            painter.line_segment([p(0.0, 0.45), p(0.0, -0.7)], stroke);
            painter.add(egui::Shape::line(
                vec![p(-0.35, -0.35), p(0.0, -0.75), p(0.35, -0.35)],
                stroke,
            ));
        }
        Icon::Camera => {
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.8, -0.45), p(0.8, 0.65)),
                3.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.add(egui::Shape::line(
                vec![
                    p(-0.35, -0.45),
                    p(-0.2, -0.72),
                    p(0.2, -0.72),
                    p(0.35, -0.45),
                ],
                stroke,
            ));
            painter.circle_stroke(p(0.0, 0.1), 0.32 * s, stroke);
        }
        Icon::Video => {
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-0.85, -0.5), p(0.25, 0.5)),
                3.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.add(egui::Shape::convex_polygon(
                vec![p(0.3, -0.05), p(0.85, -0.5), p(0.85, 0.5), p(0.3, 0.05)],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::Options => {
            for (i, knob) in [0.35f32, -0.3, 0.1].iter().enumerate() {
                let y = -0.5 + i as f32 * 0.5;
                painter.line_segment([p(-0.75, y), p(0.75, y)], thin);
                painter.circle_filled(p(*knob, y), 0.17 * s, color);
            }
        }
        Icon::ChevronDown => {
            painter.add(egui::Shape::line(
                vec![p(-0.55, -0.25), p(0.0, 0.35), p(0.55, -0.25)],
                stroke,
            ));
        }
    }
}

fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(panel_color())
        .stroke(egui::Stroke::new(1.0_f32, panel_border()))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(6, 4))
        .shadow(egui::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 120),
        })
}

/// Icon-only toolbar button. Returns true when clicked.
fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(BTN, BTN),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 8.0, selected_bg());
    } else if enabled && response.hovered() {
        painter.rect_filled(rect, 8.0, hover_bg());
    }
    let color = if enabled {
        ICON_COLOR
    } else {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 90)
    };
    draw_icon(painter, rect.shrink(8.0), icon, color);
    let response = response.on_hover_text(tooltip);
    enabled && response.clicked()
}

fn text_width(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(size),
            ICON_COLOR,
        )
        .size()
        .x
    })
}

/// Icon + text action-bar button. Returns true when clicked.
fn action_button(
    ui: &mut egui::Ui,
    icon: Option<Icon>,
    text: &str,
    enabled: bool,
    tooltip: &str,
    chevron: bool,
) -> bool {
    let font_size = 15.0;
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let chevron_w = if chevron { 16.0 } else { 0.0 };
    let w = 12.0 + icon_w + text_width(ui, text, font_size) + chevron_w + 12.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(w, BTN),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let painter = ui.painter();
    if enabled && response.hovered() {
        painter.rect_filled(rect, 8.0, hover_bg());
    }
    let color = if enabled {
        ICON_COLOR
    } else {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 100)
    };
    let mut x = rect.min.x + 12.0;
    if let Some(icon) = icon {
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(x + 9.0, rect.center().y),
            egui::vec2(18.0, 18.0),
        );
        draw_icon(painter, icon_rect, icon, color);
        x += icon_w;
    }
    painter.text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(font_size),
        color,
    );
    if chevron {
        let chev_rect = egui::Rect::from_center_size(
            egui::pos2(rect.max.x - 14.0, rect.center().y),
            egui::vec2(14.0, 14.0),
        );
        draw_icon(painter, chev_rect, Icon::ChevronDown, color);
    }
    let response = response.on_hover_text(tooltip);
    enabled && response.clicked()
}

/// Full-width menu row. Returns true when clicked.
fn menu_row(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    let w = ui.available_width().max(220.0);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(w, 36.0),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let painter = ui.painter();
    if enabled && response.hovered() {
        painter.rect_filled(rect, 6.0, hover_bg());
    }
    let color = if enabled { ICON_COLOR } else { DIM_TEXT };
    painter.text(
        egui::pos2(rect.min.x + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(15.0),
        color,
    );
    enabled && response.clicked()
}

fn v_separator(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, BTN), egui::Sense::hover());
    ui.painter().line_segment(
        [
            egui::pos2(rect.center().x, rect.min.y + 7.0),
            egui::pos2(rect.center().x, rect.max.y - 7.0),
        ],
        egui::Stroke::new(1.0_f32, panel_border()),
    );
}

// ---------------------------------------------------------------------------
// Bars and menus
// ---------------------------------------------------------------------------

impl OverlayApp {
    fn top_toolbar(&mut self, ctx: &egui::Context, screen: egui::Rect) {
        let x = screen.center().x - self.toolbar_size.x / 2.0;
        let pos = egui::pos2(x.max(screen.min.x + 4.0), screen.min.y + 10.0);
        let inner = egui::Area::new(egui::Id::new("top-toolbar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icon_button(
                            ui,
                            Icon::Undo,
                            false,
                            self.annotations.can_undo(),
                            self.label("復原 (Ctrl+Z)", "Undo (Ctrl+Z)"),
                        ) {
                            self.annotations.undo();
                        }
                        if icon_button(
                            ui,
                            Icon::Redo,
                            false,
                            self.annotations.can_redo(),
                            self.label("重做 (Ctrl+Shift+Z)", "Redo (Ctrl+Shift+Z)"),
                        ) {
                            self.annotations.redo();
                        }
                        v_separator(ui);
                        let tools: [(Tool, Icon, &str, &str); 9] = [
                            (Tool::Select, Icon::Select, "框選 (V)", "Select (V)"),
                            (Tool::Pen, Icon::Pen, "畫筆 (P)", "Pen (P)"),
                            (
                                Tool::Highlighter,
                                Icon::Highlighter,
                                "螢光筆 (H)",
                                "Highlighter (H)",
                            ),
                            (Tool::Line, Icon::Line, "直線 (L)", "Line (L)"),
                            (Tool::Arrow, Icon::Arrow, "箭頭 (A)", "Arrow (A)"),
                            (Tool::Rect, Icon::Rect, "矩形 (R)", "Rectangle (R)"),
                            (Tool::Ellipse, Icon::Ellipse, "橢圓 (E)", "Ellipse (E)"),
                            (Tool::Pixelate, Icon::Pixelate, "馬賽克 (M)", "Pixelate (M)"),
                            (Tool::Text, Icon::Text, "文字 (T)", "Text (T)"),
                        ];
                        for (tool, icon, zh, en) in tools {
                            let enabled = tool != Tool::Text || self.font_path.is_some();
                            let tip = if enabled {
                                self.label(zh, en).to_string()
                            } else {
                                self.label(
                                    "文字（找不到系統 CJK 字型，停用）",
                                    "Text (no system CJK font found, disabled)",
                                )
                                .to_string()
                            };
                            if icon_button(ui, icon, self.tool == tool, enabled, &tip) {
                                self.tool = tool;
                            }
                        }
                        v_separator(ui);
                        if icon_button(
                            ui,
                            Icon::Trash,
                            false,
                            self.annotations.can_undo(),
                            self.label("刪除全部標註", "Delete all annotations"),
                        ) {
                            self.annotations.clear();
                        }
                        if icon_button(
                            ui,
                            Icon::Settings,
                            self.menu == Some(Menu::Settings),
                            true,
                            self.label("標註設定（顏色／粗細）", "Annotation settings"),
                        ) {
                            self.menu = if self.menu == Some(Menu::Settings) {
                                None
                            } else {
                                Some(Menu::Settings)
                            };
                        }
                    });
                });
            });
        self.toolbar_size = inner.response.rect.size();
        self.ui_rects.push(inner.response.rect);
    }

    fn action_bar(&mut self, ctx: &egui::Context, screen: egui::Rect, sel_display: RectF) {
        let pos = action_bar_pos(
            sel_display,
            self.action_size.x,
            self.action_size.y,
            RectF::new(screen.min.x, screen.min.y, screen.width(), screen.height()),
            8.0,
        );
        let sel = self.selection.unwrap_or(sel_display);
        let size_label = format!("{}×{}", sel.w.round() as i32, sel.h.round() as i32);
        let save_tip = format!(
            "{} {} (Ctrl+S)",
            self.label("儲存到", "Save to"),
            self.save_dir.display()
        );
        let inner = egui::Area::new(egui::Id::new("action-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(pos.x, pos.y))
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        // Size label (physical pixels).
                        let w = text_width(ui, &size_label, 15.0) + 20.0;
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(w, BTN), egui::Sense::hover());
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            &size_label,
                            egui::FontId::proportional(15.0),
                            ICON_COLOR,
                        );
                        if action_button(
                            ui,
                            Some(Icon::Check),
                            self.label("接受", "Accept"),
                            true,
                            self.label("接受並複製 (Enter)", "Accept and copy (Enter)"),
                            false,
                        ) {
                            self.do_copy(ctx);
                        }
                        if action_button(
                            ui,
                            Some(Icon::Cancel),
                            self.label("取消", "Cancel"),
                            true,
                            self.label("取消 (Esc)", "Cancel (Esc)"),
                            false,
                        ) {
                            self.close(ctx);
                        }
                        if action_button(
                            ui,
                            Some(Icon::Save),
                            self.label("儲存", "Save"),
                            true,
                            &save_tip,
                            false,
                        ) {
                            self.do_save(ctx);
                        }
                        if action_button(
                            ui,
                            Some(Icon::SaveAs),
                            self.label("另存為…", "Save As…"),
                            true,
                            self.label("另存為 (Ctrl+Shift+S)", "Save as (Ctrl+Shift+S)"),
                            false,
                        ) {
                            self.do_save_as(ctx);
                        }
                        if action_button(
                            ui,
                            Some(Icon::Copy),
                            self.label("複製", "Copy"),
                            true,
                            self.label("複製到剪貼簿 (Ctrl+C)", "Copy to clipboard (Ctrl+C)"),
                            false,
                        ) {
                            self.do_copy(ctx);
                        }
                        let ocr_tip = if self.tesseract {
                            self.label("用 tesseract 辨識文字並複製", "OCR with tesseract and copy")
                                .to_string()
                        } else {
                            self.label(
                                "取出文字（未安裝 tesseract，停用）",
                                "Extract text (tesseract not installed, disabled)",
                            )
                            .to_string()
                        };
                        if action_button(
                            ui,
                            Some(Icon::Ocr),
                            self.label("取出文字", "Extract Text"),
                            self.tesseract,
                            &ocr_tip,
                            false,
                        ) {
                            self.do_ocr();
                        }
                        if action_button(
                            ui,
                            Some(Icon::Export),
                            self.label("匯出", "Export"),
                            true,
                            self.label("匯出選項", "Export options"),
                            true,
                        ) {
                            self.menu = if self.menu == Some(Menu::Export) {
                                None
                            } else {
                                Some(Menu::Export)
                            };
                        }
                    });
                });
            });
        self.action_size = inner.response.rect.size();
        self.ui_rects.push(inner.response.rect);
        // Export menu hangs below the action bar's right end (or above it
        // when the bar itself flipped above the selection).
        if self.menu == Some(Menu::Export) {
            let bar = inner.response.rect;
            let menu_h = 3.0 * 36.0 + 16.0;
            let y = if bar.max.y + menu_h + 6.0 <= screen.max.y {
                bar.max.y + 6.0
            } else {
                bar.min.y - menu_h - 6.0
            };
            let x = (bar.max.x - 240.0).max(screen.min.x + 4.0);
            self.export_menu(ctx, egui::pos2(x, y));
        }
    }

    fn export_menu(&mut self, ctx: &egui::Context, pos: egui::Pos2) {
        let save_row = format!(
            "{} {}",
            self.label("儲存到", "Save to"),
            self.save_dir.display()
        );
        let inner = egui::Area::new(egui::Id::new("export-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_width(228.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if menu_row(ui, self.label("複製到剪貼簿", "Copy to clipboard"), true)
                        {
                            self.menu = None;
                            self.do_copy(ctx);
                        }
                        if menu_row(ui, &save_row, true) {
                            self.menu = None;
                            self.do_save(ctx);
                        }
                        if menu_row(
                            ui,
                            self.label("用預設圖片編輯器開啟", "Open in default image editor"),
                            true,
                        ) {
                            self.menu = None;
                            self.do_export_open_editor();
                        }
                    });
                });
            });
        self.ui_rects.push(inner.response.rect);
    }

    fn bottom_bar(&mut self, ctx: &egui::Context, screen: egui::Rect) {
        let pos = egui::pos2(
            screen.max.x - self.bottom_size.x - 12.0,
            screen.max.y - self.bottom_size.y - 12.0,
        );
        let inner = egui::Area::new(egui::Id::new("bottom-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if action_button(
                            ui,
                            Some(Icon::Camera),
                            self.label("新的螢幕截圖", "New Screenshot"),
                            true,
                            self.label("重新擷取", "Capture again"),
                            true,
                        ) {
                            self.menu = if self.menu == Some(Menu::NewShot) {
                                None
                            } else {
                                Some(Menu::NewShot)
                            };
                        }
                        let (record_enabled, record_tip) = match &self.record_availability {
                            None => (true, "錄影（偵測元件中…）".to_string()),
                            Some(a) if a.usable() => (
                                true,
                                format!(
                                    "錄影（{}）存到 {}",
                                    match (self.record_system_audio, self.record_microphone) {
                                        (true, true) => "系統聲音＋麥克風",
                                        (true, false) => "含系統聲音",
                                        (false, true) => "含麥克風",
                                        (false, false) => "只有影像，沒有聲音",
                                    },
                                    self.record_dir.display()
                                ),
                            ),
                            Some(a) => (false, format!("錄影缺少元件：{}", a.missing.join("、"))),
                        };
                        if action_button(
                            ui,
                            Some(Icon::Video),
                            self.label("新的錄製", "New Recording"),
                            record_enabled,
                            &record_tip,
                            true,
                        ) {
                            self.ensure_record_probe();
                            self.menu = if self.menu == Some(Menu::NewRecord) {
                                None
                            } else {
                                Some(Menu::NewRecord)
                            };
                        }
                        if action_button(
                            ui,
                            Some(Icon::Options),
                            self.label("選項", "Options"),
                            true,
                            self.label("擷取選項", "Capture options"),
                            true,
                        ) {
                            self.menu = if self.menu == Some(Menu::Options) {
                                None
                            } else {
                                Some(Menu::Options)
                            };
                        }
                    });
                });
            });
        self.bottom_size = inner.response.rect.size();
        self.ui_rects.push(inner.response.rect);
        let bar = inner.response.rect;
        if inner.response.hovered() {
            self.ensure_record_probe();
        }
        match self.menu {
            Some(Menu::NewShot) => {
                let menu_h = 4.0 * 36.0 + 16.0;
                let pos = egui::pos2(bar.min.x, bar.min.y - menu_h - 6.0);
                self.new_shot_menu(ctx, pos);
            }
            Some(Menu::NewRecord) => {
                let menu_h = 3.0 * 36.0 + 44.0;
                let pos = egui::pos2(bar.min.x + 150.0, bar.min.y - menu_h - 6.0);
                self.new_record_menu(ctx, pos);
            }
            Some(Menu::Options) => {
                let pos = egui::pos2(bar.max.x - 300.0, bar.min.y - 6.0);
                self.options_panel(ctx, pos, true);
            }
            Some(Menu::Settings) => {
                let x = screen.center().x - 150.0;
                self.options_panel(ctx, egui::pos2(x, screen.min.y + 10.0 + BAR_H + 6.0), false);
            }
            _ => {}
        }
    }

    fn new_shot_menu(&mut self, ctx: &egui::Context, pos: egui::Pos2) {
        let inner = egui::Area::new(egui::Id::new("new-shot-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_width(240.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if menu_row(ui, self.label("矩形區域", "Rectangular region"), true) {
                            self.tool = Tool::Select;
                            self.queue_capture(ctx, CaptureMode::ActiveScreen, true);
                        }
                        if menu_row(
                            ui,
                            self.label("全螢幕（所有螢幕）", "Full screen (all)"),
                            true,
                        ) {
                            self.queue_capture(ctx, CaptureMode::Workspace, true);
                        }
                        if menu_row(ui, self.label("目前螢幕", "Current screen"), true) {
                            self.queue_capture(ctx, CaptureMode::ActiveScreen, true);
                        }
                        if menu_row(ui, self.label("作用中視窗", "Active window"), true) {
                            self.queue_capture(ctx, CaptureMode::ActiveWindow, true);
                        }
                    });
                });
            });
        self.ui_rects.push(inner.response.rect);
    }

    fn new_record_menu(&mut self, ctx: &egui::Context, pos: egui::Pos2) {
        // Rows stay disabled while the (deferred) probe is running or
        // components are missing; the tooltip on the record button
        // explains which.
        let usable = self
            .record_availability
            .as_ref()
            .is_some_and(|a| a.usable());
        let inner = egui::Area::new(egui::Id::new("new-record-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_width(260.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            egui::RichText::new(
                                match (self.record_system_audio, self.record_microphone) {
                                    (true, true) => self.label(
                                        "錄影含系統聲音＋麥克風",
                                        "System audio + microphone",
                                    ),
                                    (true, false) => {
                                        self.label("錄影含系統聲音", "With system audio")
                                    }
                                    (false, true) => self.label("錄影含麥克風", "With microphone"),
                                    (false, false) => {
                                        self.label("錄影只有影像，沒有聲音", "Video only, no audio")
                                    }
                                },
                            )
                            .color(DIM_TEXT)
                            .size(12.0),
                        );
                        if menu_row(ui, self.label("全螢幕", "Full screen"), usable) {
                            self.start_recording(ctx, crate::record::SOURCE_MONITOR);
                        }
                        if menu_row(ui, self.label("視窗", "Window"), usable) {
                            self.start_recording(ctx, crate::record::SOURCE_WINDOW);
                        }
                        if menu_row(
                            ui,
                            self.label("螢幕或視窗（選擇器決定）", "Screen or window (picker)"),
                            usable,
                        ) {
                            self.start_recording(
                                ctx,
                                crate::record::SOURCE_MONITOR | crate::record::SOURCE_WINDOW,
                            );
                        }
                    });
                });
            });
        self.ui_rects.push(inner.response.rect);
    }

    /// Options/settings panel. `full` includes capture options (cursor,
    /// delay, save folder); the toolbar settings gear shows annotation
    /// color/thickness only. Anchored by its bottom edge when `full`.
    fn options_panel(&mut self, ctx: &egui::Context, anchor: egui::Pos2, full: bool) {
        // Estimate height so the bottom-anchored variant sits above the bar.
        let est_h = if full { 760.0 } else { 150.0 };
        let pos = if full {
            egui::pos2(anchor.x, anchor.y - est_h)
        } else {
            anchor
        };
        let mut cursor_changed = false;
        let inner = egui::Area::new(egui::Id::new(if full {
            "options-panel"
        } else {
            "settings-panel"
        }))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            panel_frame().show(ui, |ui| {
                ui.set_width(288.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let dark = egui::Visuals::dark();
                    *ui.visuals_mut() = dark;
                    if full {
                        let label = self.label("包含游標", "Include cursor").to_string();
                        if ui.checkbox(&mut self.include_cursor, label).changed() {
                            cursor_changed = true;
                        }
                        let label = self
                            .label("錄系統聲音", "Record system audio")
                            .to_string();
                        if ui.checkbox(&mut self.record_system_audio, label).changed() {
                            let _ = crate::config::save_bool(
                                "record_system_audio",
                                self.record_system_audio,
                            );
                        }
                        let label = self.label("錄麥克風", "Record microphone").to_string();
                        if ui.checkbox(&mut self.record_microphone, label).changed() {
                            let _ = crate::config::save_bool(
                                "record_microphone",
                                self.record_microphone,
                            );
                        }
                        ui.label(
                            egui::RichText::new(self.label(
                                "錄影膠囊預設隱藏、不會入鏡；停止用系統匣圖示或 Print 鍵（系統匣叫出膠囊後會入鏡）",
                                "Recording capsule stays hidden and out of the recording; stop from the tray icon or Print key (showing it from the tray puts it in frame)",
                            ))
                            .color(DIM_TEXT)
                            .size(12.0),
                        );
                        let label = self.label("Discord 低錄影模式（5 秒自動停、≤20MB、1080p30）", "Discord low mode (5s auto-stop, <=20MB, 1080p30)").to_string();
                        if ui.checkbox(&mut self.record_low_mode, label).changed() {
                            let _ = crate::config::save_bool("record_low_mode", self.record_low_mode);
                        }
                        // Recording fps / quality / resolution / encoder.
                        // Persisted to config.toml; the detached record
                        // process reads them at start.
                        ui.horizontal(|ui| {
                            ui.label(self.label("錄影 FPS", "Recording FPS"));
                            for fps in crate::config::RECORD_FPS_CHOICES {
                                if ui
                                    .selectable_label(self.record_fps == fps, fps.to_string())
                                    .clicked()
                                {
                                    self.record_fps = fps;
                                    let _ = crate::config::save_u32("record_fps", fps);
                                }
                            }
                        });
                        if self.record_fps > 60 {
                            ui.label(
                                egui::RichText::new(self.label(
                                    "120fps 需螢幕更新率、compositor 與編碼器都跟得上；螢幕 60Hz 時實際就是 60fps",
                                    "120 fps needs display refresh, compositor and encoder to sustain it; a 60 Hz display records 60 fps",
                                ))
                                .color(DIM_TEXT)
                                .size(12.0),
                            );
                        }
                        ui.horizontal(|ui| {
                            ui.label(self.label("錄影畫質", "Quality"));
                            for (q, zh, en, kbps) in [
                                ("low", "低", "Low", 6000),
                                ("balanced", "均衡", "Balanced", 12000),
                                ("high", "高", "High", 20000),
                                ("ultra", "極致", "Ultra", 35000),
                            ] {
                                let eff = if self.record_fps > 60 {
                                    kbps * self.record_fps / 60
                                } else {
                                    kbps
                                };
                                let text = format!("{} {}k", self.label(zh, en), eff / 1000);
                                if ui
                                    .selectable_label(self.record_quality == q, text)
                                    .clicked()
                                {
                                    self.record_quality = q.to_string();
                                    let _ = crate::config::save_str("record_quality", q);
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(self.label("錄影解析度", "Resolution"));
                            for (h, zh, en) in [
                                (0, "原生", "Native"),
                                (1080, "1080p", "1080p"),
                                (720, "720p", "720p"),
                            ] {
                                if ui
                                    .selectable_label(
                                        self.record_max_height == h,
                                        self.label(zh, en),
                                    )
                                    .clicked()
                                {
                                    self.record_max_height = h;
                                    let _ =
                                        crate::config::save_u32("record_max_height", h);
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(self.label("編碼器", "Encoder"));
                            for (e, zh, en) in [
                                ("auto", "自動", "Auto"),
                                ("nvenc", "NVENC", "NVENC"),
                                ("vaapi", "VAAPI", "VAAPI"),
                                ("x264", "x264", "x264"),
                            ] {
                                if ui
                                    .selectable_label(
                                        self.record_encoder == e,
                                        self.label(zh, en),
                                    )
                                    .clicked()
                                {
                                    self.record_encoder = e.to_string();
                                    let _ = crate::config::save_str("record_encoder", e);
                                }
                            }
                        });
                        ui.label(
                            egui::RichText::new(self.label(
                                "自動：有 NVIDIA 顯卡用 NVENC，否則 VAAPI，再退 x264；選的不可用會自動退回",
                                "Auto: NVENC when an NVIDIA GPU is present, else VAAPI, then x264; unavailable choices fall back",
                            ))
                            .color(DIM_TEXT)
                            .size(12.0),
                        );
                        ui.horizontal(|ui| {
                            ui.label(self.label("延遲（秒）", "Delay (s)"));
                            ui.add(egui::Slider::new(&mut self.delay_secs, 0..=10));
                        });
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}",
                                self.label("儲存資料夾：", "Save folder:"),
                                self.save_dir.display()
                            ))
                            .color(DIM_TEXT)
                            .size(13.0),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}",
                                self.label("錄影資料夾：", "Recording folder:"),
                                self.record_dir.display()
                            ))
                            .color(DIM_TEXT)
                            .size(13.0),
                        );
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(format!("rustshot {}", crate::update::CURRENT_VERSION));
                            let check_label = if self.checking_update {
                                self.label("檢查中…", "Checking…")
                            } else {
                                self.label("檢查更新", "Check for updates")
                            };
                            if ui
                                .add_enabled(!self.checking_update, egui::Button::new(check_label))
                                .clicked()
                            {
                                self.start_manual_update_check();
                            }
                        });
                        if !self.update_status.is_empty() {
                            ui.label(
                                egui::RichText::new(&self.update_status)
                                    .color(DIM_TEXT)
                                    .size(12.0),
                            );
                        }
                        ui.separator();
                    }
                    ui.label(self.label("標註顏色", "Annotation color"));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (color, zh, en) in PALETTE {
                            let fill = egui::Color32::from_rgba_unmultiplied(
                                color[0], color[1], color[2], color[3],
                            );
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::click());
                            ui.painter().rect_filled(rect, 6.0, fill);
                            if self.color == color {
                                ui.painter().rect_stroke(
                                    rect,
                                    6.0,
                                    egui::Stroke::new(2.5_f32, ACCENT),
                                    egui::StrokeKind::Outside,
                                );
                            }
                            if response.on_hover_text(self.label(zh, en)).clicked() {
                                self.color = color;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(self.label("粗細", "Thickness"));
                        ui.add(egui::Slider::new(&mut self.thickness, 1.0..=12.0));
                    });
                });
            });
        });
        self.ui_rects.push(inner.response.rect);
        if cursor_changed {
            // Recapture the same mode with the new cursor setting, keeping
            // the current selection/annotations.
            let mode = self.mode;
            self.queue_capture(ctx, mode, false);
        }
    }

    fn status_toast(&mut self, ctx: &egui::Context, screen: egui::Rect) {
        if self.status.is_empty() {
            return;
        }
        let pos = egui::pos2(screen.min.x + 12.0, screen.max.y - BAR_H - 24.0);
        let inner = egui::Area::new(egui::Id::new("status-toast"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_max_width(560.0);
                    let color = if self.status_is_error {
                        egui::Color32::from_rgb(255, 150, 140)
                    } else {
                        ICON_COLOR
                    };
                    ui.label(egui::RichText::new(&self.status).color(color).size(14.0));
                });
            });
        self.ui_rects.push(inner.response.rect);
    }

    fn ocr_panel(&mut self, ctx: &egui::Context, screen: egui::Rect) {
        let Some(text) = self.ocr_result.clone() else {
            return;
        };
        let pos = egui::pos2(screen.center().x - 260.0, screen.center().y - 160.0);
        let inner = egui::Area::new(egui::Id::new("ocr-panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_width(520.0);
                    *ui.visuals_mut() = egui::Visuals::dark();
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(self.label("取出文字", "Extracted text"))
                                .color(ICON_COLOR)
                                .size(16.0)
                                .strong(),
                        );
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(&text).color(ICON_COLOR).size(14.0));
                            });
                        ui.horizontal(|ui| {
                            if ui.button(self.label("複製文字", "Copy text")).clicked() {
                                match clipboard::copy_text(&text) {
                                    Ok(()) => self.set_status(
                                        self.label("已複製辨識文字", "OCR text copied"),
                                        false,
                                    ),
                                    Err(e) => self.set_status(e.to_string(), true),
                                }
                            }
                            if ui.button(self.label("關閉", "Close")).clicked() {
                                self.ocr_result = None;
                            }
                        });
                    });
                });
            });
        self.ui_rects.push(inner.response.rect);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewUiAction {
    None,
    Close,
    ChangeLocation,
    OpenFolder,
    CopyPath,
}

impl OverlayApp {
    /// Post-save preview card, bottom-right inside the overlay (above the
    /// bottom bar). Not a separate window and not a system notification.
    fn save_preview_card(&mut self, ctx: &egui::Context, screen: egui::Rect) {
        if self.save_preview.is_none() {
            return;
        }
        let mut action = PreviewUiAction::None;
        let pos = egui::pos2(
            (screen.max.x - self.preview_size.x - 12.0).max(screen.min.x + 4.0),
            (screen.max.y - self.preview_size.y - BAR_H - 24.0).max(screen.min.y + 4.0),
        );
        let frame = egui::Frame::new()
            .fill(egui::Color32::from_rgba_unmultiplied(24, 26, 30, 244))
            .stroke(egui::Stroke::new(
                1.0_f32,
                egui::Color32::from_rgba_unmultiplied(43, 179, 240, 120),
            ))
            .corner_radius(14.0)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .shadow(egui::Shadow {
                offset: [0, 6],
                blur: 20,
                spread: 0,
                color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 140),
            });
        let inner = egui::Area::new(egui::Id::new("save-preview-card"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                frame.show(ui, |ui| {
                    ui.set_width(356.0);
                    *ui.visuals_mut() = egui::Visuals::dark();
                    let preview = self.save_preview.as_ref().unwrap();
                    // Header: saved label + close X.
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(self.label("已儲存截圖", "Screenshot saved"))
                                .color(ACCENT)
                                .size(14.0)
                                .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                            if response.hovered() {
                                ui.painter().rect_filled(rect, 6.0, hover_bg());
                            }
                            let c = rect.center();
                            let stroke = egui::Stroke::new(1.8_f32, ICON_COLOR);
                            ui.painter().line_segment(
                                [
                                    egui::pos2(c.x - 5.0, c.y - 5.0),
                                    egui::pos2(c.x + 5.0, c.y + 5.0),
                                ],
                                stroke,
                            );
                            ui.painter().line_segment(
                                [
                                    egui::pos2(c.x + 5.0, c.y - 5.0),
                                    egui::pos2(c.x - 5.0, c.y + 5.0),
                                ],
                                stroke,
                            );
                            if response
                                .on_hover_text(self.label("關閉 (Esc)", "Close (Esc)"))
                                .clicked()
                            {
                                action = PreviewUiAction::Close;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    // Thumbnail + file facts.
                    ui.horizontal(|ui| {
                        let scale = (128.0 / preview.thumb_size.x.max(1.0))
                            .min(80.0 / preview.thumb_size.y.max(1.0));
                        let disp = preview.thumb_size * scale;
                        let (rect, _) = ui.allocate_exact_size(disp, egui::Sense::hover());
                        ui.painter().image(
                            preview.texture.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                        ui.painter().rect_stroke(
                            rect,
                            4.0,
                            egui::Stroke::new(1.0_f32, panel_border()),
                            egui::StrokeKind::Outside,
                        );
                        ui.vertical(|ui| {
                            ui.set_max_width(212.0);
                            ui.label(
                                egui::RichText::new(preview.state.file_name())
                                    .color(ICON_COLOR)
                                    .size(14.0)
                                    .strong(),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} {}",
                                    self.label("存在：", "Saved to:"),
                                    preview.state.path.display()
                                ))
                                .color(DIM_TEXT)
                                .size(12.0),
                            );
                            ui.label(
                                egui::RichText::new(crate::preview::format_size(
                                    preview.state.size_bytes,
                                ))
                                .color(DIM_TEXT)
                                .size(12.0),
                            );
                        });
                    });
                    if let Some((msg, is_error)) = &preview.state.message {
                        ui.add_space(2.0);
                        let color = if *is_error {
                            egui::Color32::from_rgb(255, 150, 140)
                        } else {
                            ACCENT
                        };
                        ui.label(egui::RichText::new(msg).color(color).size(12.5));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui
                            .button(self.label("更改位置", "Change location"))
                            .clicked()
                        {
                            action = PreviewUiAction::ChangeLocation;
                        }
                        if ui.button(self.label("開啟資料夾", "Open folder")).clicked() {
                            action = PreviewUiAction::OpenFolder;
                        }
                        if ui.button(self.label("複製路徑", "Copy path")).clicked() {
                            action = PreviewUiAction::CopyPath;
                        }
                    });
                    ui.add_space(6.0);
                    // Countdown bar (pauses while hovering the card).
                    let (bar_rect, bar_response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 3.0),
                        egui::Sense::hover(),
                    );
                    let _ = bar_response.on_hover_text(format!(
                        "{} {:.0}s",
                        self.label("約", "Closes in about"),
                        preview.state.remaining().as_secs_f32().ceil()
                    ));
                    ui.painter().rect_filled(
                        bar_rect,
                        1.5,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36),
                    );
                    let frac = preview.state.remaining_fraction();
                    if frac > 0.0 {
                        let mut fill = bar_rect;
                        fill.max.x = fill.min.x + bar_rect.width() * frac;
                        ui.painter().rect_filled(fill, 1.5, ACCENT);
                    }
                });
            });
        self.preview_size = inner.response.rect.size();
        self.preview_rect = Some(inner.response.rect);
        self.ui_rects.push(inner.response.rect);
        match action {
            PreviewUiAction::None => {}
            PreviewUiAction::Close => {
                if let Some(preview) = self.save_preview.as_ref() {
                    if preview.state.on_close_button()
                        == crate::preview::PreviewAction::CloseAndExit
                    {
                        self.close(ctx);
                    }
                }
            }
            PreviewUiAction::ChangeLocation => self.preview_change_location(ctx),
            PreviewUiAction::OpenFolder => self.preview_open_folder(),
            PreviewUiAction::CopyPath => self.preview_copy_path(),
        }
    }

    fn preview_change_location(&mut self, _ctx: &egui::Context) {
        let Some(preview) = self.save_preview.as_mut() else {
            return;
        };
        let current = preview.state.path.clone();
        match pick_save_path(&current) {
            Ok(Some(new_path)) => {
                let result = crate::preview::move_saved_file(&current, &new_path);
                if result.is_ok() {
                    eprintln!("moved: {}", new_path.display());
                }
                preview.state.apply_move_result(result);
            }
            Ok(None) => preview.state.reset_timer(),
            Err(e) => preview.state.set_message(e, true),
        }
    }

    fn preview_open_folder(&mut self) {
        let Some(preview) = self.save_preview.as_mut() else {
            return;
        };
        let dir = preview
            .state
            .path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        match std::process::Command::new("xdg-open").arg(&dir).spawn() {
            Ok(_) => preview.state.reset_timer(),
            Err(e) => preview
                .state
                .set_message(format!("開啟資料夾失敗：{e}"), true),
        }
    }

    fn preview_copy_path(&mut self) {
        let copied_label = self.label("已複製路徑", "Path copied").to_string();
        let Some(preview) = self.save_preview.as_mut() else {
            return;
        };
        let path = preview.state.path.display().to_string();
        match clipboard::copy_text(&path) {
            Ok(()) => preview.state.set_message(copied_label, false),
            Err(e) => preview.state.set_message(e.to_string(), true),
        }
    }
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

impl OverlayApp {
    /// Draw the frozen frame and handle pointer interaction.
    /// Returns the selection in display coordinates, if any.
    fn canvas(&mut self, ctx: &egui::Context, screen: egui::Rect) -> Option<RectF> {
        // Whether the pointer is over last frame's bars/menus,
        // computed before the panel closure borrows self mutably
        // (was: cloning prev_ui_rects every frame for the closure).
        let (hover_in_ui, interact_in_ui) = ctx.input(|i| {
            let in_ui = |pos: Option<egui::Pos2>| {
                pos.is_some_and(|pos| self.prev_ui_rects.iter().any(|r| r.contains(pos)))
            };
            (in_ui(i.pointer.hover_pos()), in_ui(i.pointer.interact_pos()))
        });
        let mut sel_display = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
            .show(ctx, |ui| {
                let avail = screen;
                let drawn = fit_rect(
                    self.image.width,
                    self.image.height,
                    RectF::new(avail.min.x, avail.min.y, avail.width(), avail.height()),
                );
                let drawn_rect = egui::Rect::from_min_size(
                    egui::pos2(drawn.x, drawn.y),
                    egui::vec2(drawn.w, drawn.h),
                );
                let response = ui.allocate_rect(avail, egui::Sense::click_and_drag());
                let painter = ui.painter_at(avail);
                painter.image(
                    self.texture.id(),
                    drawn_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );

                let (img_w, img_h) = (self.image.width, self.image.height);
                let to_image = |pos: egui::Pos2| {
                    display_to_image(PointF::new(pos.x, pos.y), drawn, img_w, img_h)
                };
                let to_image_clamped = |pos: egui::Pos2| {
                    let x = ((pos.x - drawn.x) / drawn.w.max(1.0) * img_w as f32)
                        .clamp(0.0, img_w as f32);
                    let y = ((pos.y - drawn.y) / drawn.h.max(1.0) * img_h as f32)
                        .clamp(0.0, img_h as f32);
                    PointF::new(x, y)
                };
                let to_display = |p: PointF| {
                    let d = image_to_display(p, drawn, img_w, img_h);
                    egui::pos2(d.x, d.y)
                };
                let display_scale = drawn.w / img_w.max(1) as f32;
                let bounds = self.image_bounds();

                // Cursor feedback.
                if let Some(pos) = response.hover_pos() {
                    if !hover_in_ui {
                        let icon = match (self.tool, self.selection) {
                            (Tool::Select, Some(sel)) => {
                                let sel_d = RectF::new(
                                    to_display(PointF::new(sel.x, sel.y)).x,
                                    to_display(PointF::new(sel.x, sel.y)).y,
                                    sel.w * display_scale,
                                    sel.h * display_scale,
                                );
                                if let Some(handle) =
                                    hit_handle(sel_d, PointF::new(pos.x, pos.y), 10.0)
                                {
                                    match handle {
                                        Handle::TopLeft | Handle::BottomRight => {
                                            egui::CursorIcon::ResizeNwSe
                                        }
                                        Handle::TopRight | Handle::BottomLeft => {
                                            egui::CursorIcon::ResizeNeSw
                                        }
                                        Handle::Left | Handle::Right => {
                                            egui::CursorIcon::ResizeHorizontal
                                        }
                                        Handle::Top | Handle::Bottom => {
                                            egui::CursorIcon::ResizeVertical
                                        }
                                    }
                                } else if to_image(pos).map(|p| sel.contains(p)).unwrap_or(false) {
                                    egui::CursorIcon::Move
                                } else {
                                    egui::CursorIcon::Crosshair
                                }
                            }
                            (Tool::Text, _) => egui::CursorIcon::Text,
                            _ => egui::CursorIcon::Crosshair,
                        };
                        ctx.set_cursor_icon(icon);
                    }
                }

                // Text tool: click places the editor.
                if self.save_preview.is_none() && self.tool == Tool::Text && response.clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if !interact_in_ui && self.font_path.is_some() {
                            self.commit_text_edit();
                            self.text_edit = Some(TextEditState {
                                pos: to_image_clamped(pos),
                                text: String::new(),
                                focus: true,
                            });
                        }
                    }
                }

                if response.drag_started() && self.save_preview.is_none() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if !interact_in_ui {
                            self.menu = None;
                            let img_pt = to_image_clamped(pos);
                            self.drag = match self.tool {
                                Tool::Select => {
                                    if let Some(sel) = self.selection {
                                        let tl = to_display(PointF::new(sel.x, sel.y));
                                        let sel_d = RectF::new(
                                            tl.x,
                                            tl.y,
                                            sel.w * display_scale,
                                            sel.h * display_scale,
                                        );
                                        if let Some(handle) =
                                            hit_handle(sel_d, PointF::new(pos.x, pos.y), 10.0)
                                        {
                                            DragState::Resizing { handle, orig: sel }
                                        } else if sel.contains(img_pt) {
                                            DragState::Moving {
                                                start: img_pt,
                                                orig: sel,
                                            }
                                        } else {
                                            DragState::Selecting {
                                                start: img_pt,
                                                current: img_pt,
                                            }
                                        }
                                    } else {
                                        DragState::Selecting {
                                            start: img_pt,
                                            current: img_pt,
                                        }
                                    }
                                }
                                Tool::Text => DragState::None,
                                _ => DragState::Annotating {
                                    start: img_pt,
                                    current: img_pt,
                                    points: vec![img_pt],
                                },
                            };
                        }
                    }
                }
                if response.dragged() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let img_pt = to_image_clamped(pos);
                        match &mut self.drag {
                            DragState::Selecting { start, current } => {
                                *current = img_pt;
                                self.selection = Some(RectF::from_corners(*start, *current));
                            }
                            DragState::Moving { start, orig } => {
                                self.selection = Some(move_rect_clamped(
                                    *orig,
                                    img_pt.x - start.x,
                                    img_pt.y - start.y,
                                    bounds,
                                ));
                            }
                            DragState::Resizing { handle, orig } => {
                                self.selection =
                                    Some(resize_rect(*orig, *handle, img_pt, bounds, 8.0));
                            }
                            DragState::Annotating {
                                current, points, ..
                            } => {
                                *current = img_pt;
                                if matches!(self.tool, Tool::Pen | Tool::Highlighter) {
                                    points.push(img_pt);
                                }
                            }
                            DragState::None => {}
                        }
                    }
                }
                if response.drag_stopped() {
                    match self.drag {
                        DragState::Selecting { .. } => {
                            self.drag = DragState::None;
                            if let Some(sel) = self.selection {
                                if sel.w < 2.0 || sel.h < 2.0 {
                                    self.selection = None;
                                }
                            }
                        }
                        DragState::Annotating { .. } => self.finish_current_shape(),
                        _ => self.drag = DragState::None,
                    }
                }

                // Dim outside the selection, cyan border, handles.
                if let Some(sel) = self.selection {
                    let s_min = to_display(PointF::new(sel.x, sel.y));
                    let s_max = to_display(PointF::new(sel.right(), sel.bottom()));
                    sel_display = Some(RectF::new(
                        s_min.x,
                        s_min.y,
                        s_max.x - s_min.x,
                        s_max.y - s_min.y,
                    ));
                    let dim = egui::Color32::from_rgba_unmultiplied(0, 0, 0, 140);
                    let full = drawn_rect;
                    for r in [
                        egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, s_min.y)),
                        egui::Rect::from_min_max(egui::pos2(full.min.x, s_max.y), full.max),
                        egui::Rect::from_min_max(
                            egui::pos2(full.min.x, s_min.y),
                            egui::pos2(s_min.x, s_max.y),
                        ),
                        egui::Rect::from_min_max(
                            egui::pos2(s_max.x, s_min.y),
                            egui::pos2(full.max.x, s_max.y),
                        ),
                    ] {
                        if r.is_positive() {
                            painter.rect_filled(r, 0.0, dim);
                        }
                    }
                }

                // Committed + in-progress annotation previews.
                let draw_shape = |painter: &egui::Painter, shape: &Shape| {
                    let stroke_of = |color: [u8; 4], width: f32| {
                        egui::Stroke::new(
                            (width * display_scale).max(1.0),
                            egui::Color32::from_rgba_unmultiplied(
                                color[0], color[1], color[2], color[3],
                            ),
                        )
                    };
                    let rect_of = |rect: &RectF| {
                        egui::Rect::from_min_max(
                            to_display(PointF::new(rect.x, rect.y)),
                            to_display(PointF::new(rect.right(), rect.bottom())),
                        )
                    };
                    match shape {
                        Shape::Rect { rect, color, width } => {
                            painter.rect_stroke(
                                rect_of(rect),
                                0.0,
                                stroke_of(*color, *width),
                                egui::StrokeKind::Middle,
                            );
                        }
                        Shape::Ellipse { rect, color, width } => {
                            let r = rect_of(rect);
                            let pts: Vec<egui::Pos2> = (0..=64)
                                .map(|i| {
                                    let t = i as f32 / 64.0 * std::f32::consts::TAU;
                                    egui::pos2(
                                        r.center().x + r.width() / 2.0 * t.cos(),
                                        r.center().y + r.height() / 2.0 * t.sin(),
                                    )
                                })
                                .collect();
                            painter.add(egui::Shape::line(pts, stroke_of(*color, *width)));
                        }
                        Shape::Line {
                            from,
                            to,
                            color,
                            width,
                        } => {
                            painter.line_segment(
                                [to_display(*from), to_display(*to)],
                                stroke_of(*color, *width),
                            );
                        }
                        Shape::Arrow {
                            from,
                            to,
                            color,
                            width,
                        } => {
                            let a = to_display(*from);
                            let b = to_display(*to);
                            let stroke = stroke_of(*color, *width);
                            painter.line_segment([a, b], stroke);
                            let angle = (b.y - a.y).atan2(b.x - a.x);
                            let head = (width * display_scale * 4.0).max(10.0);
                            for sign in [1.0f32, -1.0] {
                                let ha = angle + sign * std::f32::consts::PI * 5.0 / 6.0;
                                painter.line_segment(
                                    [b, egui::pos2(b.x + head * ha.cos(), b.y + head * ha.sin())],
                                    stroke,
                                );
                            }
                        }
                        Shape::Pen {
                            points,
                            color,
                            width,
                        }
                        | Shape::Highlighter {
                            points,
                            color,
                            width,
                        } => {
                            let stroke = stroke_of(*color, *width);
                            if points.len() == 1 {
                                painter.circle_filled(
                                    to_display(points[0]),
                                    (width * display_scale / 2.0).max(1.0),
                                    stroke.color,
                                );
                            }
                            for pair in points.windows(2) {
                                painter.line_segment(
                                    [to_display(pair[0]), to_display(pair[1])],
                                    stroke,
                                );
                            }
                        }
                        Shape::Pixelate { rect, .. } => {
                            // Preview is translucent gray; the mosaic is
                            // applied at export (documented limitation).
                            let r = rect_of(rect);
                            painter.rect_filled(
                                r,
                                0.0,
                                egui::Color32::from_rgba_unmultiplied(128, 128, 128, 120),
                            );
                            painter.rect_stroke(
                                r,
                                0.0,
                                egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
                                egui::StrokeKind::Middle,
                            );
                        }
                        Shape::Text {
                            pos,
                            text,
                            color,
                            size,
                        } => {
                            painter.text(
                                to_display(*pos),
                                egui::Align2::LEFT_TOP,
                                text,
                                egui::FontId::proportional((size * display_scale).max(10.0)),
                                egui::Color32::from_rgba_unmultiplied(
                                    color[0], color[1], color[2], color[3],
                                ),
                            );
                        }
                    }
                };
                for shape in self.annotations.shapes() {
                    draw_shape(&painter, shape);
                }
                if let DragState::Annotating {
                    start,
                    current,
                    points,
                } = &self.drag
                {
                    let preview = match self.tool {
                        Tool::Rect => Some(Shape::Rect {
                            rect: RectF::from_corners(*start, *current),
                            color: self.color,
                            width: self.thickness,
                        }),
                        Tool::Ellipse => Some(Shape::Ellipse {
                            rect: RectF::from_corners(*start, *current),
                            color: self.color,
                            width: self.thickness,
                        }),
                        Tool::Line => Some(Shape::Line {
                            from: *start,
                            to: *current,
                            color: self.color,
                            width: self.thickness,
                        }),
                        Tool::Arrow => Some(Shape::Arrow {
                            from: *start,
                            to: *current,
                            color: self.color,
                            width: self.thickness,
                        }),
                        Tool::Pen => Some(Shape::Pen {
                            points: points.clone(),
                            color: self.color,
                            width: self.thickness,
                        }),
                        Tool::Highlighter => {
                            let mut color = self.color;
                            color[3] = 110;
                            Some(Shape::Highlighter {
                                points: points.clone(),
                                color,
                                width: (self.thickness * 5.0).max(12.0),
                            })
                        }
                        Tool::Pixelate => Some(Shape::Pixelate {
                            rect: RectF::from_corners(*start, *current),
                            block: 14,
                        }),
                        Tool::Select | Tool::Text => None,
                    };
                    if let Some(shape) = preview {
                        draw_shape(&painter, &shape);
                    }
                }

                // Selection border + handles on top of annotations.
                if let Some(sel) = self.selection {
                    let s_min = to_display(PointF::new(sel.x, sel.y));
                    let s_max = to_display(PointF::new(sel.right(), sel.bottom()));
                    let sel_rect = egui::Rect::from_min_max(s_min, s_max);
                    painter.rect_stroke(
                        sel_rect,
                        0.0,
                        egui::Stroke::new(2.5_f32, ACCENT),
                        egui::StrokeKind::Middle,
                    );
                    let sel_d = RectF::new(s_min.x, s_min.y, s_max.x - s_min.x, s_max.y - s_min.y);
                    for handle in ALL_HANDLES {
                        let c = handle.position(sel_d);
                        painter.circle_filled(egui::pos2(c.x, c.y), 6.0, ACCENT);
                        painter.circle_stroke(
                            egui::pos2(c.x, c.y),
                            6.0,
                            egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
                        );
                    }
                }

                // Text editor floating at the click point.
                if self.text_edit.is_some() {
                    let edit_pos = self.text_edit.as_ref().unwrap().pos;
                    let disp = to_display(edit_pos);
                    let mut commit = false;
                    let mut cancel = false;
                    let inner = egui::Area::new(egui::Id::new("text-editor"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(disp)
                        .show(ctx, |ui| {
                            panel_frame().show(ui, |ui| {
                                *ui.visuals_mut() = egui::Visuals::dark();
                                let hint = self
                                    .label("輸入文字，Enter 確認", "Type text, Enter to confirm")
                                    .to_string();
                                let edit = self.text_edit.as_mut().unwrap();
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut edit.text)
                                        .desired_width(240.0)
                                        .hint_text(hint),
                                );
                                if edit.focus {
                                    response.request_focus();
                                    edit.focus = false;
                                }
                                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    commit = true;
                                }
                                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                    cancel = true;
                                }
                            });
                        });
                    self.ui_rects.push(inner.response.rect);
                    if commit {
                        self.commit_text_edit();
                    } else if cancel {
                        self.text_edit = None;
                    }
                }
            });
        sel_display
    }
}

impl eframe::App for OverlayApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background(ctx);
        self.poll_pending_capture(ctx);
        let screen = ctx.screen_rect();

        // Post-save preview card: Esc, a press anywhere outside the card,
        // or the countdown (paused on hover) closes and exits. Other
        // shortcuts and canvas interaction are inert while it is up.
        let preview_active = self.save_preview.is_some();
        if preview_active && !self.finished {
            let (esc, pressed_pos, hover_pos, dt) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::Escape),
                    if i.pointer.primary_pressed() {
                        i.pointer.interact_pos()
                    } else {
                        None
                    },
                    i.pointer.hover_pos(),
                    i.stable_dt,
                )
            });
            let card_rect = self.preview_rect;
            let inside = |pos: egui::Pos2| card_rect.map(|r| r.contains(pos)).unwrap_or(false);
            if esc {
                if let Some(preview) = self.save_preview.as_ref() {
                    if preview.state.on_escape() == crate::preview::PreviewAction::CloseAndExit {
                        self.close(ctx);
                        return;
                    }
                }
            }
            if let Some(pos) = pressed_pos {
                if let Some(preview) = self.save_preview.as_ref() {
                    if preview.state.on_click(inside(pos))
                        == crate::preview::PreviewAction::CloseAndExit
                    {
                        self.close(ctx);
                        return;
                    }
                }
            }
            let hovered = hover_pos.map(inside).unwrap_or(false);
            if let Some(preview) = self.save_preview.as_mut() {
                if preview.state.tick(Duration::from_secs_f32(dt), hovered)
                    == crate::preview::PreviewAction::CloseAndExit
                {
                    self.close(ctx);
                    return;
                }
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        // Keyboard shortcuts (suppressed while editing text, except the
        // editor's own Enter/Esc handled in the canvas).
        if self.text_edit.is_none() && !self.finished && !preview_active {
            let keys = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::Escape),
                    i.key_pressed(egui::Key::Enter),
                    // egui-winit translates Ctrl+C into Event::Copy
                    // and may not deliver Key::C at all; accept both
                    // so Ctrl+C copies exactly like the Copy button.
                    (i.modifiers.ctrl && i.key_pressed(egui::Key::C))
                        || i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                    i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::S),
                    i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::S),
                    i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    (i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                        || (i.modifiers.ctrl && i.key_pressed(egui::Key::Y)),
                )
            });
            let (esc, enter, ctrl_c, ctrl_s, ctrl_shift_s, ctrl_z, redo_key) = keys;
            if esc {
                if self.menu.is_some() {
                    self.menu = None;
                } else if self.ocr_result.is_some() {
                    self.ocr_result = None;
                } else {
                    self.close(ctx);
                    return;
                }
            }
            if ctrl_z {
                self.annotations.undo();
            }
            if redo_key {
                self.annotations.redo();
            }
            if ctrl_c && self.ocr_result.is_some() {
                // OCR panel open: Ctrl+C copies the extracted text,
                // same as its copy button.
                if let Some(text) = self.ocr_result.clone() {
                    match clipboard::copy_text(&text) {
                        Ok(()) => self.set_status(
                            self.label("已複製辨識文字", "OCR text copied"),
                            false,
                        ),
                        Err(e) => self.set_status(e.to_string(), true),
                    }
                }
                return;
            }
            if enter || ctrl_c {
                self.do_copy(ctx);
                return;
            }
            if ctrl_s {
                self.do_save(ctx);
                return;
            }
            if ctrl_shift_s {
                self.do_save_as(ctx);
                return;
            }
            // Tool shortcuts + arrow-key nudge.
            let (tool_key, nudge) = ctx.input(|i| {
                let tool = if i.modifiers.ctrl || i.modifiers.alt {
                    None
                } else if i.key_pressed(egui::Key::V) {
                    Some(Tool::Select)
                } else if i.key_pressed(egui::Key::P) {
                    Some(Tool::Pen)
                } else if i.key_pressed(egui::Key::H) {
                    Some(Tool::Highlighter)
                } else if i.key_pressed(egui::Key::L) {
                    Some(Tool::Line)
                } else if i.key_pressed(egui::Key::A) {
                    Some(Tool::Arrow)
                } else if i.key_pressed(egui::Key::R) {
                    Some(Tool::Rect)
                } else if i.key_pressed(egui::Key::E) {
                    Some(Tool::Ellipse)
                } else if i.key_pressed(egui::Key::M) {
                    Some(Tool::Pixelate)
                } else if i.key_pressed(egui::Key::T) {
                    Some(Tool::Text)
                } else {
                    None
                };
                let step = if i.modifiers.shift { 10.0 } else { 1.0 };
                let mut dx = 0.0;
                let mut dy = 0.0;
                if i.key_pressed(egui::Key::ArrowLeft) {
                    dx -= step;
                }
                if i.key_pressed(egui::Key::ArrowRight) {
                    dx += step;
                }
                if i.key_pressed(egui::Key::ArrowUp) {
                    dy -= step;
                }
                if i.key_pressed(egui::Key::ArrowDown) {
                    dy += step;
                }
                (tool, (dx, dy))
            });
            if let Some(tool) = tool_key {
                if tool != Tool::Text || self.font_path.is_some() {
                    self.tool = tool;
                }
            }
            if nudge != (0.0, 0.0) {
                if let Some(sel) = self.selection {
                    self.selection = Some(move_rect_clamped(
                        sel,
                        nudge.0,
                        nudge.1,
                        self.image_bounds(),
                    ));
                }
            }
        }

        self.ui_rects.clear();
        let sel_display = self.canvas(ctx, screen);
        self.top_toolbar(ctx, screen);
        if let (Some(sel_d), true) = (
            sel_display,
            !matches!(self.drag, DragState::Selecting { .. }),
        ) {
            self.action_bar(ctx, screen, sel_d);
        }
        self.bottom_bar(ctx, screen);
        if let Some(banner) = &self.update_banner {
            let pos = egui::pos2(screen.center().x - 280.0, screen.min.y + BAR_H + 18.0);
            let inner = egui::Area::new(egui::Id::new("update-banner"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(560.0);
                        ui.label(egui::RichText::new(banner).color(ACCENT).size(14.0));
                    });
                });
            self.ui_rects.push(inner.response.rect);
        }
        self.status_toast(ctx, screen);
        self.ocr_panel(ctx, screen);
        self.save_preview_card(ctx, screen);
        self.prev_ui_rects = std::mem::take(&mut self.ui_rects);
    }
}

pub fn run_overlay(image: Image) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rustshot")
            .with_app_id("rustshot")
            .with_fullscreen(true)
            .with_decorations(false),
        ..Default::default()
    };
    eframe::run_native(
        "rustshot",
        options,
        Box::new(|cc| Ok(Box::new(OverlayApp::new(cc, image)))),
    )
    .map_err(|e| format!("overlay 視窗啟動失敗：{e}"))
}
