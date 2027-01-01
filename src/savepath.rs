//! Default save directory resolution for screenshots and recordings.
//!
//! Screenshots go into a screenshots subfolder of the XDG Pictures
//! directory and recordings into a screencasts subfolder of the XDG
//! Videos directory (the same places desktop tools use by default),
//! resolved at runtime — no user path is ever hard-coded:
//!
//! 1. Media dir: the matching `XDG_*_DIR` from `user-dirs.dirs`, else
//!    `xdg-user-dir`, else `~/Pictures` / `~/Videos`.
//! 2. Subfolder: an existing localized name wins (`螢幕截圖` /
//!    `螢幕錄影`), then an existing English name (`Screenshots` /
//!    `Screencasts`); if neither exists, the name follows the locale
//!    (created on save via `create_dir_all`).

use std::path::{Path, PathBuf};

/// Parse one `XDG_*_DIR` key out of `user-dirs.dirs` content.
///
/// Handles quoted values and `$HOME`/`${HOME}`/`~/` expansion. Returns
/// `None` when the key is missing, relative, or set to `$HOME` itself
/// (which per the xdg-user-dirs spec means the directory is disabled).
pub fn parse_user_dirs_key(content: &str, home: &Path, key_name: &str) -> Option<PathBuf> {
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != key_name {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        if value.is_empty() || value == "$HOME" || value == "${HOME}" || value == "~" {
            return None;
        }
        for prefix in ["$HOME/", "${HOME}/", "~/"] {
            if let Some(rest) = value.strip_prefix(prefix) {
                return Some(home.join(rest));
            }
        }
        let path = PathBuf::from(value);
        return if path.is_absolute() { Some(path) } else { None };
    }
    None
}

/// Parse `XDG_PICTURES_DIR` out of `user-dirs.dirs` content.
#[cfg(test)]
pub fn parse_user_dirs_pictures(content: &str, home: &Path) -> Option<PathBuf> {
    parse_user_dirs_key(content, home, "XDG_PICTURES_DIR")
}

/// Media directory (Pictures/Videos) from the fallback chain: parsed
/// `user-dirs.dirs` value, then `xdg-user-dir` output, then
/// `~/<fallback_name>`. An answer equal to `$HOME` means "disabled".
pub fn media_dir(
    home: &Path,
    user_dirs_content: Option<&str>,
    key: &str,
    xdg_user_dir_output: Option<&str>,
    fallback_name: &str,
) -> PathBuf {
    if let Some(dir) = user_dirs_content.and_then(|c| parse_user_dirs_key(c, home, key)) {
        return dir;
    }
    if let Some(out) = xdg_user_dir_output {
        let out = out.trim();
        let path = PathBuf::from(out);
        if !out.is_empty() && path.is_absolute() && path != home {
            return path;
        }
    }
    home.join(fallback_name)
}

/// Localized subfolder inside a media directory: existing `zh_name`
/// first, then existing `en_name`, otherwise chosen by locale.
pub fn media_subdir(parent: &Path, zh_name: &str, en_name: &str, locale: Option<&str>) -> PathBuf {
    let zh = parent.join(zh_name);
    if zh.is_dir() {
        return zh;
    }
    let en = parent.join(en_name);
    if en.is_dir() {
        return en;
    }
    match locale {
        Some(l) if l.to_ascii_lowercase().starts_with("zh") => zh,
        _ => en,
    }
}

/// Pictures directory from the fallback chain: parsed `user-dirs.dirs`
/// value, then `xdg-user-dir PICTURES` output, then `~/Pictures`.
/// An `xdg-user-dir` answer equal to `$HOME` means "disabled" and is
/// skipped, as are empty or relative answers.
#[cfg(test)]
pub fn pictures_dir(
    home: &Path,
    user_dirs_content: Option<&str>,
    xdg_user_dir_output: Option<&str>,
) -> PathBuf {
    if let Some(dir) = user_dirs_content.and_then(|c| parse_user_dirs_pictures(c, home)) {
        return dir;
    }
    if let Some(out) = xdg_user_dir_output {
        let out = out.trim();
        let path = PathBuf::from(out);
        if !out.is_empty() && path.is_absolute() && path != home {
            return path;
        }
    }
    home.join("Pictures")
}

/// Screenshots subfolder inside `pictures`: existing `螢幕截圖` first,
/// then existing `Screenshots`, otherwise chosen by locale for creation.
#[cfg(test)]
pub fn screenshots_subdir(pictures: &Path, locale: Option<&str>) -> PathBuf {
    media_subdir(pictures, "螢幕截圖", "Screenshots", locale)
}

/// Full resolution from injectable inputs (used by tests).
#[cfg(test)]
pub fn resolve_save_dir(
    home: &Path,
    user_dirs_content: Option<&str>,
    xdg_user_dir_output: Option<&str>,
    locale: Option<&str>,
) -> PathBuf {
    let pictures = pictures_dir(home, user_dirs_content, xdg_user_dir_output);
    screenshots_subdir(&pictures, locale)
}

fn runtime_media_dir(
    key: &str,
    xdg_name: &str,
    fallback_name: &str,
    zh: &str,
    en: &str,
) -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let content = std::fs::read_to_string(config_home.join("user-dirs.dirs")).ok();
    let parsed = content
        .as_deref()
        .and_then(|c| parse_user_dirs_key(c, &home, key));
    let xdg_output = if parsed.is_none() {
        std::process::Command::new("xdg-user-dir")
            .arg(xdg_name)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        None
    };
    let locale = std::env::var("LC_ALL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LANG").ok().filter(|s| !s.is_empty()));
    let parent = media_dir(
        &home,
        content.as_deref(),
        key,
        xdg_output.as_deref(),
        fallback_name,
    );
    media_subdir(&parent, zh, en, locale.as_deref())
}

/// Runtime default screenshot directory (XDG Pictures/螢幕截圖).
pub fn default_save_dir() -> PathBuf {
    runtime_media_dir(
        "XDG_PICTURES_DIR",
        "PICTURES",
        "Pictures",
        "螢幕截圖",
        "Screenshots",
    )
}

/// Runtime default recording directory (XDG Videos/螢幕錄影).
pub fn default_record_dir() -> PathBuf {
    runtime_media_dir(
        "XDG_VIDEOS_DIR",
        "VIDEOS",
        "Videos",
        "螢幕錄影",
        "Screencasts",
    )
}

/// Timestamped recording file name with the given extension.
pub fn default_record_filename(ext: &str) -> String {
    format!("rustshot-{}.{ext}", timestamp_stamp())
}

fn timestamp_stamp() -> String {
    std::process::Command::new("date")
        .arg("+%Y%m%d-%H%M%S")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{secs}")
        })
}

/// Timestamped file name: `rustshot-YYYYMMDD-HHMMSS.png` (local time via
/// `date`, falling back to unix seconds).
pub fn default_filename() -> String {
    format!("rustshot-{}.png", timestamp_stamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rustshot-savepath-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_quoted_home_relative_pictures() {
        let home = Path::new("/home/example");
        let content =
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/桌面\"\nXDG_PICTURES_DIR=\"$HOME/圖片\"\n";
        assert_eq!(
            parse_user_dirs_pictures(content, home),
            Some(PathBuf::from("/home/example/圖片"))
        );
    }

    #[test]
    fn parses_single_quotes_braces_and_absolute() {
        let home = Path::new("/home/example");
        assert_eq!(
            parse_user_dirs_pictures("XDG_PICTURES_DIR='${HOME}/Pictures'\n", home),
            Some(PathBuf::from("/home/example/Pictures"))
        );
        assert_eq!(
            parse_user_dirs_pictures("XDG_PICTURES_DIR=\"/data/pics\"\n", home),
            Some(PathBuf::from("/data/pics"))
        );
        assert_eq!(
            parse_user_dirs_pictures("XDG_PICTURES_DIR=~/圖片\n", home),
            Some(PathBuf::from("/home/example/圖片"))
        );
    }

    #[test]
    fn disabled_missing_or_relative_pictures_is_none() {
        let home = Path::new("/home/example");
        assert_eq!(
            parse_user_dirs_pictures("XDG_PICTURES_DIR=\"$HOME\"\n", home),
            None
        );
        assert_eq!(
            parse_user_dirs_pictures("XDG_DESKTOP_DIR=\"$HOME/x\"\n", home),
            None
        );
        assert_eq!(
            parse_user_dirs_pictures("XDG_PICTURES_DIR=\"relative/pics\"\n", home),
            None
        );
        assert_eq!(parse_user_dirs_pictures("", home), None);
    }

    #[test]
    fn fallback_chain_order() {
        let home = Path::new("/home/example");
        // user-dirs.dirs wins over xdg-user-dir output.
        assert_eq!(
            pictures_dir(
                home,
                Some("XDG_PICTURES_DIR=\"$HOME/圖片\"\n"),
                Some("/elsewhere/Pictures\n")
            ),
            PathBuf::from("/home/example/圖片")
        );
        // xdg-user-dir output wins over ~/Pictures.
        assert_eq!(
            pictures_dir(home, None, Some("/elsewhere/圖片\n")),
            PathBuf::from("/elsewhere/圖片")
        );
        // Disabled (== $HOME), empty, relative, and missing all fall back.
        for out in [Some("/home/example\n"), Some(""), Some("relative"), None] {
            assert_eq!(
                pictures_dir(home, None, out),
                PathBuf::from("/home/example/Pictures")
            );
        }
    }

    #[test]
    fn subdir_existing_zh_wins_over_en_and_locale() {
        let pictures = temp_dir("both");
        std::fs::create_dir_all(pictures.join("螢幕截圖")).unwrap();
        std::fs::create_dir_all(pictures.join("Screenshots")).unwrap();
        assert_eq!(
            screenshots_subdir(&pictures, Some("en_US.UTF-8")),
            pictures.join("螢幕截圖")
        );
        std::fs::remove_dir_all(&pictures).unwrap();
    }

    #[test]
    fn subdir_existing_en_used_when_no_zh() {
        let pictures = temp_dir("en-only");
        std::fs::create_dir_all(pictures.join("Screenshots")).unwrap();
        assert_eq!(
            screenshots_subdir(&pictures, Some("zh_TW.UTF-8")),
            pictures.join("Screenshots")
        );
        std::fs::remove_dir_all(&pictures).unwrap();
    }

    #[test]
    fn subdir_created_name_follows_locale() {
        let pictures = temp_dir("neither");
        assert_eq!(
            screenshots_subdir(&pictures, Some("zh_TW.UTF-8")),
            pictures.join("螢幕截圖")
        );
        assert_eq!(
            screenshots_subdir(&pictures, Some("zh_CN.UTF-8")),
            pictures.join("螢幕截圖")
        );
        assert_eq!(
            screenshots_subdir(&pictures, Some("en_US.UTF-8")),
            pictures.join("Screenshots")
        );
        assert_eq!(
            screenshots_subdir(&pictures, None),
            pictures.join("Screenshots")
        );
        std::fs::remove_dir_all(&pictures).unwrap();
    }

    #[test]
    fn resolve_combines_chain_and_subdir() {
        let home = temp_dir("resolve");
        let pictures = home.join("圖片");
        std::fs::create_dir_all(pictures.join("螢幕截圖")).unwrap();
        let content = "XDG_PICTURES_DIR=\"$HOME/圖片\"\n";
        assert_eq!(
            resolve_save_dir(&home, Some(content), None, Some("en_US.UTF-8")),
            pictures.join("螢幕截圖")
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn videos_key_and_record_subdir() {
        let home = temp_dir("videos");
        let videos = home.join("影片");
        std::fs::create_dir_all(videos.join("螢幕錄影")).unwrap();
        let content = "XDG_VIDEOS_DIR=\"$HOME/影片\"\nXDG_PICTURES_DIR=\"$HOME/圖片\"\n";
        assert_eq!(
            parse_user_dirs_key(content, &home, "XDG_VIDEOS_DIR"),
            Some(videos.clone())
        );
        let parent = media_dir(&home, Some(content), "XDG_VIDEOS_DIR", None, "Videos");
        assert_eq!(
            media_subdir(&parent, "螢幕錄影", "Screencasts", Some("en_US.UTF-8")),
            videos.join("螢幕錄影")
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn record_subdir_locale_and_fallback() {
        let home = Path::new("/home/example");
        assert_eq!(
            media_dir(home, None, "XDG_VIDEOS_DIR", None, "Videos"),
            PathBuf::from("/home/example/Videos")
        );
        let parent = temp_dir("rec-locale");
        assert_eq!(
            media_subdir(&parent, "螢幕錄影", "Screencasts", Some("zh_TW.UTF-8")),
            parent.join("螢幕錄影")
        );
        assert_eq!(
            media_subdir(&parent, "螢幕錄影", "Screencasts", Some("en_US.UTF-8")),
            parent.join("Screencasts")
        );
        std::fs::remove_dir_all(&parent).unwrap();
    }
}
