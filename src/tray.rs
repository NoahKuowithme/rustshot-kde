//! StatusNotifierItem system-tray icon shown only while recording.
//!
//! Implemented directly on zbus (already a dependency for the portal)
//! against the freedesktop StatusNotifierItem specification as used
//! by Plasma: item interface `org.kde.StatusNotifierItem` at
//! `/StatusNotifierItem`, registered with `org.kde.StatusNotifierWatcher`
//! via `RegisterStatusNotifierItem(service)` where service is our
//! well-known bus name `org.kde.StatusNotifierItem-<pid>-1`.
//! Right-click menu is a minimal `com.canonical.dbusmenu` at
//! `/MenuBar` (the host opens it when the `Menu` property is set;
//! `ContextMenu(x, y)` is the fallback for hosts without dbusmenu).
//! The icon disappears when the recorder process exits and the bus
//! name is released; the watcher drops the item on name loss.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use crate::record::StopControl;

pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const MENU_PATH: &str = "/MenuBar";
pub const MENU_STOP_ID: i32 = 1;

/// Pure assembly of the SNI property values (unit-tested).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayProperties {
    pub category: &'static str,
    pub id: &'static str,
    pub title: String,
    pub status: &'static str,
    pub icon_name: &'static str,
    pub tooltip_title: String,
    pub tooltip_body: String,
    pub item_is_menu: bool,
}

pub fn tray_properties(
    output: &std::path::Path,
    elapsed_secs: u64,
    has_audio: bool,
    low_mode: bool,
    size_bytes: u64,
) -> TrayProperties {
    TrayProperties {
        category: "ApplicationStatus",
        id: "rustshot-record",
        title: format!(
            "rustshot 錄影中 {:02}:{:02}",
            elapsed_secs / 60,
            elapsed_secs % 60
        ),
        status: "Active",
        // Theme icon; names are preferred over pixmaps by hosts.
        icon_name: "media-record",
        tooltip_title: if low_mode {
            // Discord countdown/size live here now: no capsule
            // window may exist while recording.
            let left = crate::config::LOW_MODE_SECONDS.saturating_sub(elapsed_secs);
            format!("Discord 低錄影 {left}s · {:.1}/20 MB", size_bytes as f64 / 1e6)
        } else if has_audio {
            "rustshot 錄影中（含聲音）".to_string()
        } else {
            "rustshot 錄影中（只有影像，沒有聲音）".to_string()
        },
        tooltip_body: format!("存到 {}\n左鍵停止錄影，右鍵開啟選單\n錄影期間不顯示任何 rustshot 視窗", output.display()),
        item_is_menu: false,
    }
}

/// SNI ToolTip property type: (icon name, icon pixmaps, title, body).
type ToolTip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

struct TrayItem {
    output: PathBuf,
    started: Instant,
    stop: Arc<StopControl>,
    has_audio: bool,
    low_mode: bool,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl TrayItem {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &'static str {
        "rustshot-record"
    }
    #[zbus(property)]
    fn title(&self) -> String {
        tray_properties(
            &self.output,
            self.started.elapsed().as_secs(),
            self.has_audio,
            self.low_mode,
            std::fs::metadata(&self.output).map(|m| m.len()).unwrap_or(0),
        )
        .title
    }
    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }
    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }
    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        "media-record"
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }
    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        ""
    }
    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }
    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }
    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }
    #[zbus(property)]
    fn attention_movie_name(&self) -> &'static str {
        ""
    }
    #[zbus(property)]
    fn tool_tip(&self) -> ToolTip {
        let props = tray_properties(
            &self.output,
            self.started.elapsed().as_secs(),
            self.has_audio,
            self.low_mode,
            std::fs::metadata(&self.output).map(|m| m.len()).unwrap_or(0),
        );
        (
            props.icon_name.to_string(),
            Vec::new(),
            props.tooltip_title,
            props.tooltip_body,
        )
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str(MENU_PATH).expect("static path")
    }

    /// Primary click: stop the recording (same escalation path as
    /// the Print-key toggle and `record --stop`).
    fn activate(&self, _x: i32, _y: i32) {
        self.stop.request();
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {}
    /// Fallback for hosts without dbusmenu support: treat as stop,
    /// since we cannot draw our own menu window here.
    fn context_menu(&self, _x: i32, _y: i32) {
        self.stop.request();
    }
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

type MenuLayout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn menu_item(id: i32, label: &str) -> OwnedValue {
    let mut props: HashMap<String, OwnedValue> = HashMap::new();
    props.insert(
        "label".to_string(),
        OwnedValue::try_from(Value::from(label)).expect("string value"),
    );
    props.insert(
        "enabled".to_string(),
        OwnedValue::try_from(Value::from(true)).expect("bool value"),
    );
    props.insert(
        "visible".to_string(),
        OwnedValue::try_from(Value::from(true)).expect("bool value"),
    );
    let item: MenuLayout = (id, props, Vec::new());
    OwnedValue::try_from(Value::from(item)).expect("menu item structure")
}

pub fn menu_layout() -> (u32, MenuLayout) {
    let mut root_props: HashMap<String, OwnedValue> = HashMap::new();
    root_props.insert(
        "children-display".to_string(),
        OwnedValue::try_from(Value::from("submenu")).expect("string value"),
    );
    (
        1,
        (
            0,
            root_props,
            // Stop only: no capsule to summon and no folder window
            // to open mid-recording (both would enter the file;
            // Wayland has no per-window capture exclusion).
            vec![menu_item(MENU_STOP_ID, "停止錄影")],
        ),
    )
}

struct TrayMenu {
    stop: Arc<StopControl>,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl TrayMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }
    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        _parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuLayout) {
        menu_layout()
    }

    fn get_group_properties(
        &self,
        _ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        Vec::new()
    }

    fn get_property(&self, _id: i32, _name: &str) -> OwnedValue {
        OwnedValue::try_from(Value::from("")).expect("string value")
    }

    fn event(&self, id: i32, event_id: &str, _data: OwnedValue, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        if id == MENU_STOP_ID {
            self.stop.request();
        }
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
}

/// Register the tray icon for the duration of one recording. Returns
/// the connection to keep alive; dropping it (recorder exit) removes
/// the icon. Failure is non-fatal: recording continues, stop via
/// Print key or `record --stop`. This icon (in the panel) is the
/// only rustshot presence while recording; no window is created.
pub fn spawn(
    output: PathBuf,
    started: Instant,
    stop: Arc<StopControl>,
    has_audio: bool,
    low_mode: bool,
) -> Option<Connection> {
    let bus_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let item = TrayItem {
        output,
        started,
        stop: stop.clone(),
        has_audio,
        low_mode,
    };
    let menu = TrayMenu { stop };
    let conn = Builder::session()
        .ok()?
        .name(bus_name.as_str())
        .ok()?
        .serve_at(ITEM_PATH, item)
        .ok()?
        .serve_at(MENU_PATH, menu)
        .ok()?
        .build()
        .ok()?;
    let registered = conn.call_method(
        Some("org.kde.StatusNotifierWatcher"),
        "/StatusNotifierWatcher",
        Some("org.kde.StatusNotifierWatcher"),
        "RegisterStatusNotifierItem",
        &(bus_name.as_str(),),
    );
    match registered {
        Ok(_) => Some(conn),
        Err(e) => {
            eprintln!(
                "rustshot: 系統匣圖示註冊失敗（{e}），錄影繼續，停止請用 Print 鍵或 record --stop"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_carry_path_and_stop_hint() {
        let props = tray_properties(
            std::path::Path::new("/videos/螢幕錄影/rustshot-x.mp4"),
            125,
            true,
            false,
            0,
        );
        assert_eq!(props.category, "ApplicationStatus");
        assert_eq!(props.status, "Active");
        assert_eq!(props.icon_name, "media-record");
        assert!(!props.item_is_menu);
        assert!(props.title.contains("02:05"), "{}", props.title);
        assert!(props
            .tooltip_body
            .contains("/videos/螢幕錄影/rustshot-x.mp4"));
        assert!(props.tooltip_body.contains("左鍵停止"));
        assert!(props.tooltip_title.contains("含聲音"));
    }

    #[test]
    fn menu_is_stop_only_no_capsule_no_folder() {
        // Nothing in the tray menu may put a window on screen
        // mid-recording (it would be recorded).
        let (revision, (root_id, _props, children)) = menu_layout();
        assert_eq!(revision, 1);
        assert_eq!(root_id, 0);
        assert_eq!(children.len(), 1);
    }

    #[test]
    fn low_mode_status_lives_in_tray_tooltip() {
        let props = tray_properties(
            std::path::Path::new("/videos/x.mp4"),
            2,
            true,
            true,
            6_400_000,
        );
        assert!(props.tooltip_title.contains("Discord 低錄影 3s"), "{}", props.tooltip_title);
        assert!(props.tooltip_title.contains("6.4/20 MB"), "{}", props.tooltip_title);
    }
}
