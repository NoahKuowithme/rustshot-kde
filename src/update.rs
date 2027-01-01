//! Self-update client for GitHub Releases.
//!
//! Source repo resolution: `RUSTSHOT_UPDATE_REPO` environment variable,
//! then `update_repo` in `~/.config/rustshot/config.toml`, then the
//! built-in default [`DEFAULT_UPDATE_REPO`]. The repo does not exist
//! yet at the time of writing, so checks will fail with a clear error
//! until it is created and the first release is published — nothing
//! here pretends the channel already works.
//!
//! HTTP transport is the system `curl` (no TLS stack linked in);
//! JSON parsing is `serde_json`. Downloads are verified against the
//! release's `.sha256` asset before `pkexec apt-get install` runs, and
//! any failure leaves the installed version untouched.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// Built-in update source (public GitHub account/repo chosen by the
/// project owner). Overridable via env var or config file.
pub const DEFAULT_UPDATE_REPO: &str = "NoahKuowithme/rustshot-kde";

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A parsed `x.y.z` version (pre-release suffixes compare lower than
/// the plain release, per semver).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub parts: [u64; 3],
    pub pre: Option<String>,
}

pub fn parse_version(s: &str) -> Option<Version> {
    let s = s.trim().strip_prefix('v').unwrap_or(s.trim());
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (s, None),
    };
    let core = core.split('+').next()?;
    let mut parts = [0u64; 3];
    let mut iter = core.split('.');
    for part in parts.iter_mut() {
        *part = iter.next()?.parse().ok()?;
    }
    if iter.next().is_some() {
        return None;
    }
    Some(Version { parts, pre })
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.parts.cmp(&other.parts) {
            Ordering::Equal => match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            },
            ord => ord,
        }
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `owner/repo` shape check (GitHub names: alphanumerics, `-`, `_`, `.`).
pub fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !s.starts_with('.')
    };
    ok(owner) && ok(name) && !name.contains('/')
}

/// Resolve the update repo: env var > config > built-in default.
/// Returns the repo and where it came from (for honest reporting).
pub fn resolve_repo(env_value: Option<&str>, config_value: Option<&str>) -> (String, &'static str) {
    if let Some(v) = env_value.map(str::trim).filter(|v| !v.is_empty()) {
        return (v.to_string(), "環境變數 RUSTSHOT_UPDATE_REPO");
    }
    if let Some(v) = config_value.map(str::trim).filter(|v| !v.is_empty()) {
        return (v.to_string(), "config.toml 的 update_repo");
    }
    (DEFAULT_UPDATE_REPO.to_string(), "內建預設")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub deb: ReleaseAsset,
    pub sha256: ReleaseAsset,
}

/// Pick the release info out of a GitHub `releases/latest` JSON body:
/// tag, the `rustshot_*_amd64.deb` asset, and its `.sha256` asset.
pub fn parse_release(json: &str) -> Result<Release, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("GitHub 回應不是有效 JSON：{e}"))?;
    if let Some(message) = value.get("message").and_then(|m| m.as_str()) {
        return Err(format!("GitHub API 錯誤：{message}"));
    }
    let tag = value
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or("GitHub 回應缺 tag_name")?
        .to_string();
    let version = parse_version(&tag).ok_or_else(|| format!("無法解析版本標籤 {tag}"))?;
    let assets = value
        .get("assets")
        .and_then(|a| a.as_array())
        .ok_or("GitHub 回應缺 assets")?;
    let mut deb = None;
    let mut sha256 = None;
    for asset in assets {
        let (Some(name), Some(url)) = (
            asset.get("name").and_then(|n| n.as_str()),
            asset.get("browser_download_url").and_then(|u| u.as_str()),
        ) else {
            continue;
        };
        if name.starts_with("rustshot_") && name.ends_with("_amd64.deb") {
            deb = Some(ReleaseAsset {
                name: name.to_string(),
                url: url.to_string(),
            });
        } else if name.starts_with("rustshot_") && name.ends_with("_amd64.deb.sha256") {
            sha256 = Some(ReleaseAsset {
                name: name.to_string(),
                url: url.to_string(),
            });
        }
    }
    Ok(Release {
        tag,
        version,
        deb: deb.ok_or("Release 裡找不到 rustshot_*_amd64.deb 資產")?,
        sha256: sha256.ok_or("Release 裡找不到 .deb.sha256 資產，拒絕未驗證的更新")?,
    })
}

fn curl_get(url: &str, accept_json: bool) -> Result<Vec<u8>, String> {
    let mut cmd = std::process::Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "30"]);
    cmd.args(["-H", &format!("User-Agent: rustshot/{CURRENT_VERSION}")]);
    if accept_json {
        cmd.args(["-H", "Accept: application/vnd.github+json"]);
    }
    let output = cmd
        .arg(url)
        .output()
        .map_err(|e| format!("執行 curl 失敗（更新需要系統 curl）：{e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let code = output.status.code().unwrap_or(-1);
        // curl 22 = HTTP error status (404 repo/release missing, 403 rate limit).
        let hint = if stderr.contains("403") {
            "（可能是 GitHub API rate limit，稍後再試）"
        } else if stderr.contains("404") {
            "（repo 或 Release 不存在：更新通道可能尚未建立）"
        } else {
            ""
        };
        Err(format!(
            "下載失敗（curl exit {code}）{hint}：{}",
            stderr.trim()
        ))
    }
}

/// Fetch and parse the latest release of `repo`.
pub fn fetch_latest(repo: &str) -> Result<Release, String> {
    if !valid_repo(repo) {
        return Err(format!("更新來源格式不正確：{repo}（應為 owner/repo）"));
    }
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body = curl_get(&url, true)?;
    parse_release(&String::from_utf8_lossy(&body))
}

/// True when `latest` is newer than the running version.
pub fn is_newer(latest: &Version) -> bool {
    parse_version(CURRENT_VERSION)
        .map(|cur| latest > &cur)
        .unwrap_or(false)
}

/// Download deb + sha256 into a temp dir, verify the hash, install via
/// `pkexec apt-get install -y`. On any failure nothing is installed.
pub fn download_and_install(release: &Release) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("rustshot-update-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("無法建立暫存目錄：{e}"))?;
    let deb_path = dir.join(&release.deb.name);
    let deb_bytes = curl_get(&release.deb.url, false)?;
    std::fs::write(&deb_path, &deb_bytes).map_err(|e| format!("寫入下載檔失敗：{e}"))?;

    let sha_body = curl_get(&release.sha256.url, false)?;
    let expected = String::from_utf8_lossy(&sha_body)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("SHA256 資產內容不正確，拒絕安裝".to_string());
    }
    let actual = sha256_hex(&deb_path)?;
    if actual != expected {
        return Err(format!(
            "SHA256 不符（預期 {expected}，實際 {actual}），拒絕安裝，舊版保留"
        ));
    }

    let status = std::process::Command::new("pkexec")
        .args(["apt-get", "install", "-y"])
        .arg(&deb_path)
        .status()
        .map_err(|e| format!("執行 pkexec 失敗：{e}"))?;
    if status.success() {
        Ok(deb_path)
    } else {
        Err(format!(
            "apt-get install 失敗（exit {}），舊版保留。下載檔在 {}",
            status.code().unwrap_or(-1),
            deb_path.display()
        ))
    }
}

fn sha256_hex(path: &Path) -> Result<String, String> {
    let output = std::process::Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|e| format!("執行 sha256sum 失敗：{e}"))?;
    if !output.status.success() {
        return Err("sha256sum 計算失敗".to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase())
}

/// Whether the periodic background check is due (>24h since last).
pub fn check_due(last_check: Option<u64>, now_unix: u64) -> bool {
    match last_check {
        None => true,
        Some(last) => now_unix.saturating_sub(last) > 24 * 3600,
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parse_and_compare() {
        assert_eq!(parse_version("v0.3.0").unwrap().parts, [0, 3, 0]);
        assert!(parse_version("0.3.1") > parse_version("0.3.0"));
        assert!(parse_version("1.0.0") > parse_version("0.99.99"));
        assert!(parse_version("0.3.0") > parse_version("0.3.0-beta.1"));
        assert!(parse_version("0.3.0-beta.2") > parse_version("0.3.0-beta.1"));
        assert_eq!(parse_version("0.3"), None);
        assert_eq!(parse_version("hello"), None);
        assert_eq!(parse_version("0.3.0.1"), None);
    }

    #[test]
    fn repo_validation_and_resolution() {
        assert!(valid_repo("owner/repo"));
        assert!(valid_repo("a-b_c/d.e_f"));
        assert!(!valid_repo("noslash"));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("/repo"));
        assert!(!valid_repo("owner/"));
        assert!(!valid_repo("own er/repo"));
        assert_eq!(resolve_repo(Some("x/y"), Some("a/b")).0, "x/y");
        assert_eq!(resolve_repo(None, Some("a/b")).0, "a/b");
        assert_eq!(resolve_repo(Some("  "), None).0, DEFAULT_UPDATE_REPO);
        assert_eq!(resolve_repo(None, None).0, DEFAULT_UPDATE_REPO);
    }

    const FIXTURE: &str = r#"{
      "tag_name": "v0.4.0",
      "name": "rustshot 0.4.0",
      "assets": [
        {"name": "rustshot-0.4.0.tar.gz", "browser_download_url": "https://example.invalid/rustshot-0.4.0.tar.gz"},
        {"name": "rustshot_0.4.0_amd64.deb", "browser_download_url": "https://example.invalid/rustshot_0.4.0_amd64.deb"},
        {"name": "rustshot_0.4.0_amd64.deb.sha256", "browser_download_url": "https://example.invalid/rustshot_0.4.0_amd64.deb.sha256"},
        {"name": "other_1.0_amd64.deb", "browser_download_url": "https://example.invalid/other.deb"}
      ]
    }"#;

    #[test]
    fn release_asset_selection() {
        let rel = parse_release(FIXTURE).unwrap();
        assert_eq!(rel.tag, "v0.4.0");
        assert_eq!(rel.version.parts, [0, 4, 0]);
        assert_eq!(rel.deb.name, "rustshot_0.4.0_amd64.deb");
        assert_eq!(rel.sha256.name, "rustshot_0.4.0_amd64.deb.sha256");
    }

    #[test]
    fn release_missing_assets_or_api_error() {
        assert!(parse_release(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_release(r#"{"tag_name":"v1.0.0","assets":[]}"#).is_err());
        // deb without sha256 must be refused.
        let no_sha = r#"{"tag_name":"v1.0.0","assets":[
          {"name":"rustshot_1.0.0_amd64.deb","browser_download_url":"https://example.invalid/x.deb"}]}"#;
        assert!(parse_release(no_sha).is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn periodic_check_due() {
        assert!(check_due(None, 1_000_000));
        assert!(!check_due(Some(1_000_000), 1_000_000 + 3600));
        assert!(check_due(Some(1_000_000), 1_000_000 + 24 * 3600 + 1));
        assert!(!check_due(Some(2_000_000), 1_000_000));
    }
}
