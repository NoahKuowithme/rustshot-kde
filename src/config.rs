//! Minimal user config: `~/.config/rustshot/config.toml`.
//!
//! Only a few keys are understood (a tiny hand-rolled parser instead
//! of a TOML dependency):
//!
//! ```toml
//! update_repo = "owner/repo"   # GitHub repo for self-update
//! last_update_check = 1735689600  # unix seconds, written by the app
//! record_system_audio = true   # record default-sink monitor (default on)
//! record_microphone = false    # record default source (default off)
//! record_fps = 30              # recording fps cap (default 30, gaming-friendly)
//! record_quality = "high"      # low|balanced|high|ultra (default high:
//!                              # 20000 kbps; low 6000, balanced 12000,
//!                              # ultra 35000; hardware encode barely
//!                              # notices, software stays conservative
//!                              # via a faster x264 preset at low)
//! record_bitrate_kbps = 20000  # explicit override of record_quality
//! record_show_capsule = false  # keep control capsule visible (default off:
//!                              # it auto-hides so it is not recorded)
//! ```
//!
//! Unknown keys and comments are preserved when the app rewrites the
//! file (only the keys above are ever written by the app).

use std::path::PathBuf;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Config {
    pub update_repo: Option<String>,
    pub last_update_check: Option<u64>,
    pub record_system_audio: Option<bool>,
    pub record_microphone: Option<bool>,
    pub record_show_capsule: Option<bool>,
    pub record_fps: Option<u32>,
    pub record_bitrate_kbps: Option<u32>,
    pub record_quality: Option<String>,
}

impl Config {
    /// System-audio recording defaults ON (the user asked for sound);
    /// microphone and always-visible capsule default OFF.
    pub fn system_audio(&self) -> bool {
        self.record_system_audio.unwrap_or(true)
    }
    pub fn microphone(&self) -> bool {
        self.record_microphone.unwrap_or(false)
    }
    pub fn show_capsule(&self) -> bool {
        self.record_show_capsule.unwrap_or(false)
    }
    /// Default 30 fps: half the capture/encode load of 60, the
    /// difference between playable and FPS-dropping while gaming.
    /// Set record_fps = 60 for smoother recordings.
    pub fn record_fps(&self) -> u32 {
        self.record_fps.filter(|f| (10..=120).contains(f)).unwrap_or(30)
    }
    /// Quality preset name, default "high". The old flat 6000 kbps
    /// default looked poor at 1440p game capture; hardware (VAAPI)
    /// encoding at 20000 kbps costs the game almost nothing extra,
    /// and software x264 gets a faster preset at lower presets.
    pub fn record_quality(&self) -> &str {
        match self.record_quality.as_deref() {
            Some(q @ ("low" | "balanced" | "high" | "ultra")) => q,
            _ => "high",
        }
    }
    pub fn record_bitrate_kbps(&self) -> u32 {
        if let Some(b) = self.record_bitrate_kbps.filter(|b| (1000..=60000).contains(b)) {
            return b;
        }
        match self.record_quality() {
            "low" => 6000,
            "balanced" => 12000,
            "ultra" => 35000,
            _ => 20000,
        }
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        if x.is_absolute() {
            return x.join("rustshot");
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("rustshot")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Parse the two known keys out of config file content. Values may be
/// double-quoted, single-quoted, or bare. Invalid lines are ignored.
pub fn parse_config(content: &str) -> Config {
    let mut cfg = Config::default();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value)
            .trim();
        match key.trim() {
            "update_repo" if !value.is_empty() => cfg.update_repo = Some(value.to_string()),
            "last_update_check" => cfg.last_update_check = value.parse().ok(),
            "record_system_audio" => cfg.record_system_audio = parse_bool(value),
            "record_microphone" => cfg.record_microphone = parse_bool(value),
            "record_show_capsule" => cfg.record_show_capsule = parse_bool(value),
            "record_fps" => cfg.record_fps = value.parse().ok(),
            "record_bitrate_kbps" => cfg.record_bitrate_kbps = value.parse().ok(),
            "record_quality" => cfg.record_quality = Some(value.to_string()),
            _ => {}
        }
    }
    cfg
}

pub fn load() -> Config {
    std::fs::read_to_string(config_path())
        .map(|c| parse_config(&c))
        .unwrap_or_default()
}

/// Rewrite one key in the config file, preserving every other line
/// (including the user's `update_repo` and comments).
fn save_key(key: &str, rendered_value: &str) -> std::io::Result<()> {
    let path = config_path();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        let is_key = line
            .trim()
            .split_once('=')
            .map(|(k, _)| k.trim() == key)
            .unwrap_or(false);
        if is_key {
            if !replaced {
                out.push(format!("{key} = {rendered_value}"));
                replaced = true;
            }
        } else {
            out.push(line.to_string());
        }
    }
    if !replaced {
        out.push(format!("{key} = {rendered_value}"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, out.join("\n") + "\n")
}

pub fn save_last_update_check(unix_secs: u64) -> std::io::Result<()> {
    save_key("last_update_check", &unix_secs.to_string())
}

/// Persist one boolean preference (options-panel toggles).
pub fn save_bool(key: &str, value: bool) -> std::io::Result<()> {
    save_key(key, if value { "true" } else { "false" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_keys_and_ignores_rest() {
        let cfg = parse_config(
            "# comment\nupdate_repo = \"owner/repo\"\nlast_update_check = 1735689600\nother = true\n",
        );
        assert_eq!(cfg.update_repo.as_deref(), Some("owner/repo"));
        assert_eq!(cfg.last_update_check, Some(1735689600));
    }

    #[test]
    fn record_preferences_defaults_and_parsing() {
        // Defaults: system audio on, microphone off, capsule hidden.
        let cfg = parse_config("");
        assert!(cfg.system_audio());
        assert!(!cfg.microphone());
        assert!(!cfg.show_capsule());
        let cfg = parse_config(
            "record_system_audio = false\nrecord_microphone = true\nrecord_show_capsule = true\n",
        );
        assert!(!cfg.system_audio());
        assert!(cfg.microphone());
        assert!(cfg.show_capsule());
        // Invalid values fall back to defaults, quoted bools parse.
        let cfg = parse_config("record_system_audio = maybe\nrecord_microphone = 'true'\n");
        assert!(cfg.system_audio());
        assert!(cfg.microphone());
    }

    #[test]
    fn record_quality_presets_and_override() {
        let cfg = parse_config("");
        assert_eq!(cfg.record_quality(), "high");
        assert_eq!(cfg.record_bitrate_kbps(), 20000);
        assert_eq!(parse_config("record_quality = \"low\"").record_bitrate_kbps(), 6000);
        assert_eq!(parse_config("record_quality = ultra").record_bitrate_kbps(), 35000);
        assert_eq!(parse_config("record_quality = bogus").record_bitrate_kbps(), 20000);
        // Explicit bitrate wins over the preset.
        assert_eq!(
            parse_config("record_quality = low\nrecord_bitrate_kbps = 9000").record_bitrate_kbps(),
            9000
        );
    }

    #[test]
    fn parses_bare_and_single_quoted_values() {
        let cfg = parse_config("update_repo = 'a/b'\nlast_update_check = nope\n");
        assert_eq!(cfg.update_repo.as_deref(), Some("a/b"));
        assert_eq!(cfg.last_update_check, None);
        assert_eq!(parse_config(""), Config::default());
    }
}
