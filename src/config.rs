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
//! record_fps = 30              # 30|60|120 (default 30, gaming-friendly;
//!                              # actual rate is also capped by the
//!                              # display refresh / compositor / encoder)
//! record_max_height = 0        # 0=native, 1080 or 720 (downscale cap)
//! record_encoder = "auto"      # auto|nvenc|vaapi|x264
//! record_quality = "high"      # low|balanced|high|ultra (default high:
//!                              # 20000 kbps; low 6000, balanced 12000,
//!                              # ultra 35000; hardware encode barely
//!                              # notices, software stays conservative
//!                              # via a faster x264 preset at low)
//! record_bitrate_kbps = 20000  # explicit override of record_quality
//! record_low_mode = false      # Discord low mode: 5s, <=20MB, 1080p30, 10Mbps
//! record_show_capsule = false  # DEPRECATED/ignored: no rustshot
//!                              # window is ever shown while recording
//!                              # (it would be recorded; Wayland has no
//!                              # per-window capture exclusion)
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
    pub record_max_height: Option<u32>,
    pub record_encoder: Option<String>,
    pub record_low_mode: Option<bool>,
}

/// FPS choices offered in the options panel. 120 is only reachable
/// when the display refresh, the compositor screencast stream and
/// the encoder all sustain it; the pipeline requests it from the
/// compositor via max-framerate instead of receiving every refresh
/// and dropping frames downstream.
pub const RECORD_FPS_CHOICES: [u32; 3] = [30, 60, 120];
pub const RECORD_QUALITY_CHOICES: [&str; 4] = ["low", "balanced", "high", "ultra"];
/// Discord low mode: 5 s clip that stays under Discord's 20 MB
/// upload cap with a wide safety margin. 10 Mbps video + 160 kbps
/// AAC for 5 s is ~6.4 MB even if the encoder overshoots 2x.
pub const LOW_MODE_SECONDS: u64 = 5;
pub const LOW_MODE_MAX_BYTES: u64 = 20_000_000;
pub const LOW_MODE_FPS: u32 = 30;
pub const LOW_MODE_MAX_HEIGHT: u32 = 1080;
pub const LOW_MODE_BITRATE_KBPS: u32 = 10_000;
pub const RECORD_ENCODER_CHOICES: [&str; 4] = ["auto", "nvenc", "vaapi", "x264"];

impl Config {
    /// System-audio recording defaults ON (the user asked for sound);
    /// microphone defaults OFF.
    pub fn system_audio(&self) -> bool {
        self.record_system_audio.unwrap_or(true)
    }
    pub fn microphone(&self) -> bool {
        self.record_microphone.unwrap_or(false)
    }
    /// Always false: the legacy `record_show_capsule` key is parsed
    /// for compatibility but ignored. No rustshot window may appear
    /// while recording, whatever old configs say.
    pub fn show_capsule(&self) -> bool {
        false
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
        self.record_bitrate_kbps_for_fps(self.record_fps())
    }
    /// Preset bitrates are sized for up to 60 fps. Above that the
    /// same bits spread over twice the frames would visibly soften
    /// motion, so scale linearly past 60 (120 fps high = 40000
    /// kbps). An explicit record_bitrate_kbps always wins verbatim.
    pub fn record_bitrate_kbps_for_fps(&self, fps: u32) -> u32 {
        if let Some(b) = self.record_bitrate_kbps.filter(|b| (1000..=120000).contains(b)) {
            return b;
        }
        let base: u32 = match self.record_quality() {
            "low" => 6000,
            "balanced" => 12000,
            "ultra" => 35000,
            _ => 20000,
        };
        if fps > 60 {
            base.saturating_mul(fps) / 60
        } else {
            base
        }
    }
    /// 0 = native resolution; 1080/720 cap the recorded height
    /// (aspect preserved, even dimensions for H.264).
    pub fn record_max_height(&self) -> u32 {
        match self.record_max_height {
            Some(h @ (720 | 1080)) => h,
            _ => 0,
        }
    }
    pub fn low_mode(&self) -> bool { self.record_low_mode.unwrap_or(false) }
    pub fn record_encoder(&self) -> &str {
        match self.record_encoder.as_deref() {
            Some(e @ ("nvenc" | "vaapi" | "x264")) => e,
            _ => "auto",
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
            "record_max_height" => cfg.record_max_height = value.parse().ok(),
            "record_encoder" => cfg.record_encoder = Some(value.to_string()),
            "record_low_mode" => cfg.record_low_mode = parse_bool(value),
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

pub fn save_u32(key: &str, value: u32) -> std::io::Result<()> {
    save_key(key, &value.to_string())
}

pub fn save_str(key: &str, value: &str) -> std::io::Result<()> {
    // Values come from fixed choice lists; still refuse anything
    // that could break out of the quoted TOML string.
    if value.chars().any(|c| c == '"' || c == '\\' || c.is_control()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid config string value",
        ));
    }
    save_key(key, &format!("\"{value}\""))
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
        // Defaults: system audio on, microphone off, no window ever.
        let cfg = parse_config("");
        assert!(cfg.system_audio());
        assert!(!cfg.microphone());
        assert!(!cfg.show_capsule());
        let cfg = parse_config(
            "record_system_audio = false\nrecord_microphone = true\nrecord_show_capsule = true\n",
        );
        assert!(!cfg.system_audio());
        assert!(cfg.microphone());
        // Legacy record_show_capsule=true is ignored: no rustshot
        // window may appear while recording.
        assert!(!cfg.show_capsule());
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
    fn record_fps_quality_scale_encoder_choices() {
        let cfg = parse_config("record_fps = 120\nrecord_max_height = 1080\nrecord_encoder = nvenc");
        assert_eq!(cfg.record_fps(), 120);
        assert_eq!(cfg.record_max_height(), 1080);
        assert_eq!(cfg.record_encoder(), "nvenc");
        // Defaults unchanged: 30 fps, native, auto, high 20000 kbps.
        let cfg = parse_config("");
        assert_eq!(cfg.record_fps(), 30);
        assert_eq!(cfg.record_max_height(), 0);
        assert_eq!(cfg.record_encoder(), "auto");
        assert_eq!(cfg.record_bitrate_kbps(), 20000);
        // Bitrate scales past 60 fps so 120 fps is not half quality.
        assert_eq!(cfg.record_bitrate_kbps_for_fps(60), 20000);
        assert_eq!(cfg.record_bitrate_kbps_for_fps(120), 40000);
        // Explicit override wins verbatim at any fps.
        let cfg = parse_config("record_bitrate_kbps = 9000");
        assert_eq!(cfg.record_bitrate_kbps_for_fps(120), 9000);
        // Bogus values fall back, never reach the pipeline.
        let cfg = parse_config("record_fps = 999\nrecord_max_height = 480\nrecord_encoder = bogus");
        assert_eq!(cfg.record_fps(), 30);
        assert_eq!(cfg.record_max_height(), 0);
        assert_eq!(cfg.record_encoder(), "auto");
    }

    #[test]
    fn low_mode_defaults_and_budget() {
        assert!(!parse_config("").low_mode());
        assert!(parse_config("record_low_mode = true").low_mode());
        // 5s at video+audio bitrate fits 20MB with >2x margin.
        let bytes = (LOW_MODE_BITRATE_KBPS as u64 + 160) * 1000 / 8 * LOW_MODE_SECONDS;
        assert!(bytes * 2 < LOW_MODE_MAX_BYTES, "{bytes}");
    }
    #[test]
    fn parses_bare_and_single_quoted_values() {
        let cfg = parse_config("update_repo = 'a/b'\nlast_update_check = nope\n");
        assert_eq!(cfg.update_repo.as_deref(), Some("a/b"));
        assert_eq!(cfg.last_update_check, None);
        assert_eq!(parse_config(""), Config::default());
    }
}
