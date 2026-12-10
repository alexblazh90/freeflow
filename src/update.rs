// Background and on-demand self-updater against GitHub Releases.
// Downloads FreeFlow-Setup.exe and launches it silently with --relaunch so
// settings, history, dictionary and downloaded models stay intact.
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_URL: &str = "https://api.github.com/repos/alexblazh90/freeflow/releases/latest";
const INSTALLER_ASSET: &str = "FreeFlow-Setup.exe";
const CHECK_INTERVAL_SECS: u64 = 6 * 3600;
const INITIAL_DELAY_SECS: u64 = 5;

static BUSY: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<UpdateState>> = Mutex::new(None);

struct BusyGuard;
impl BusyGuard {
    fn acquire() -> Option<Self> {
        BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateState {
    pub current_version: String,
    pub status: String,
    pub available_version: Option<String>,
    pub download_url: Option<String>,
    pub error: Option<String>,
    pub checked_at: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            current_version: CURRENT_VERSION.to_string(),
            status: "idle".to_string(),
            available_version: None,
            download_url: None,
            error: None,
            checked_at: None,
        }
    }
}

pub fn state_path() -> std::path::PathBuf {
    crate::config::config_dir().join("update_state.json")
}

pub fn current_state() -> UpdateState {
    if let Ok(guard) = STATE.lock() {
        if let Some(st) = guard.as_ref() {
            return st.clone();
        }
    }
    if let Ok(raw) = std::fs::read_to_string(state_path()) {
        if let Ok(mut st) = serde_json::from_str::<UpdateState>(&raw) {
            st.current_version = CURRENT_VERSION.to_string();
            return st;
        }
    }
    UpdateState::default()
}

fn save_state(st: &UpdateState) {
    if let Ok(mut guard) = STATE.lock() {
        *guard = Some(st.clone());
    }
    let dir = crate::config::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string_pretty(st) {
        let _ = std::fs::write(state_path(), json);
    }
    crate::tray::refresh_tip();
}

/// Parse a semver-like version ("v1.2.3" / "1.2" / "1.2.3-beta") into (major, minor, patch).
pub fn normalize_version(raw: &str) -> Option<(u64, u64, u64)> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    match (normalize_version(remote), normalize_version(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

/// Extract (version, installer_url) from a GitHub /releases/latest JSON response.
pub fn parse_release_json(body: &str) -> Result<(String, String), String> {
    let rel: GhRelease =
        serde_json::from_str(body).map_err(|e| format!("неверный ответ GitHub: {e}"))?;
    if rel.draft {
        return Err("релиз ещё черновик".into());
    }
    let ver = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if normalize_version(&ver).is_none() {
        return Err(format!("непонятная версия релиза: {}", rel.tag_name));
    }
    let asset = rel
        .assets
        .into_iter()
        .find(|a| a.name.eq_ignore_ascii_case(INSTALLER_ASSET) && !a.browser_download_url.is_empty())
        .ok_or_else(|| format!("в релизе {} нет {INSTALLER_ASSET}", rel.tag_name))?;
    Ok((ver, asset.browser_download_url))
}

/// Sanity-check that the downloaded bytes are actually a Windows PE executable,
/// not an HTML error/login page.
pub fn looks_like_pe_exe(bytes: &[u8]) -> bool {
    bytes.len() >= 1024 && bytes.get(0..2) == Some(b"MZ")
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn http_client(timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(format!("FreeFlow/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| e.to_string())
}

fn fetch_latest_release() -> Result<(String, String), String> {
    let client = http_client(15)?;
    let resp = client
        .get(RELEASES_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| format!("нет связи с GitHub: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub ответил {}", resp.status()));
    }
    let body = resp.text().map_err(|e| format!("ошибка чтения ответа: {e}"))?;
    parse_release_json(&body)
}

/// Auto-install only when the user allowed it, a new version is waiting, and
/// FreeFlow is idle (not recording / transcribing) so a dictation is never cut.
pub fn should_auto_install(enabled: bool, status: &str, idle: bool) -> bool {
    enabled && idle && status == "available"
}

pub fn start_background_loop() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(INITIAL_DELAY_SECS));
        loop {
            let st = check_sync();
            if st.status == "available" {
                wait_idle_and_install();
            }
            std::thread::sleep(Duration::from_secs(CHECK_INTERVAL_SECS));
        }
    });
}

/// Poll until FreeFlow is idle, then install. Re-reads the setting each time so
/// switching auto-update off in config.json takes effect without a restart.
fn wait_idle_and_install() {
    for _ in 0..(CHECK_INTERVAL_SECS / 5) {
        let enabled = crate::config::load().auto_update;
        if !enabled {
            return;
        }
        let status = current_state().status;
        if should_auto_install(enabled, &status, crate::island::is_idle()) {
            log::info!("автообновление: FreeFlow свободен, ставлю новую версию");
            install_sync();
            return;
        }
        if status != "available" {
            return;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

pub fn check_async() {
    std::thread::spawn(|| {
        let _ = check_sync();
    });
}

pub fn install_async() {
    std::thread::spawn(|| {
        install_sync();
    });
}

pub fn check_sync() -> UpdateState {
    let Some(_guard) = BusyGuard::acquire() else {
        return current_state();
    };
    let mut st = current_state();
    st.current_version = CURRENT_VERSION.to_string();
    st.status = "checking".to_string();
    st.error = None;
    save_state(&st);

    let checked_at = Some(now_iso());
    match fetch_latest_release() {
        Ok((ver, url)) => {
            if is_newer(&ver, CURRENT_VERSION) {
                log::info!("доступно обновление FreeFlow: v{ver} (текущая v{CURRENT_VERSION})");
                st.status = "available".to_string();
                st.available_version = Some(ver);
                st.download_url = Some(url);
                st.error = None;
            } else {
                log::info!("FreeFlow актуален (v{CURRENT_VERSION})");
                st.status = "up_to_date".to_string();
                st.available_version = None;
                st.download_url = None;
                st.error = None;
            }
            st.checked_at = checked_at;
        }
        Err(e) => {
            log::warn!("проверка обновлений не удалась: {e}");
            st.status = "error".to_string();
            st.error = Some(e);
            st.checked_at = checked_at;
        }
    }
    save_state(&st);
    st
}

pub fn install_sync() {
    let Some(_guard) = BusyGuard::acquire() else {
        return;
    };
    let mut st = current_state();
    st.current_version = CURRENT_VERSION.to_string();

    let (ver, url) = match (st.available_version.clone(), st.download_url.clone()) {
        (Some(v), Some(u)) if is_newer(&v, CURRENT_VERSION) => (v, u),
        _ => match fetch_latest_release() {
            Ok((v, u)) if is_newer(&v, CURRENT_VERSION) => (v, u),
            Ok(_) => {
                st.status = "up_to_date".to_string();
                st.available_version = None;
                st.download_url = None;
                st.error = None;
                st.checked_at = Some(now_iso());
                save_state(&st);
                return;
            }
            Err(e) => {
                st.status = "error".to_string();
                st.error = Some(e);
                st.checked_at = Some(now_iso());
                save_state(&st);
                return;
            }
        },
    };

    st.status = "downloading".to_string();
    st.available_version = Some(ver.clone());
    st.download_url = Some(url.clone());
    st.error = None;
    save_state(&st);

    let bytes = match http_client(180).and_then(|c| {
        c.get(&url)
            .send()
            .map_err(|e| format!("ошибка скачивания: {e}"))
            .and_then(|r| {
                if !r.status().is_success() {
                    return Err(format!("сервер ответил {}", r.status()));
                }
                r.bytes().map_err(|e| format!("ошибка загрузки файла: {e}"))
            })
    }) {
        Ok(b) => b,
        Err(e) => {
            log::error!("не удалось скачать обновление v{ver}: {e}");
            st.status = "error".to_string();
            st.error = Some(e);
            save_state(&st);
            return;
        }
    };

    if !looks_like_pe_exe(&bytes) {
        log::error!("скачанный файл не похож на установщик Windows");
        st.status = "error".to_string();
        st.error = Some("скачанный файл повреждён".into());
        save_state(&st);
        return;
    }

    let installer_path = std::env::temp_dir().join("FreeFlow-Setup-update.exe");
    if let Err(e) = std::fs::write(&installer_path, &bytes) {
        log::error!("не смог сохранить установщик: {e}");
        st.status = "error".to_string();
        st.error = Some(format!("ошибка записи: {e}"));
        save_state(&st);
        return;
    }

    st.status = "installing".to_string();
    st.error = None;
    save_state(&st);

    let root = crate::config::app_root();
    log::info!("запускаю установку v{ver} в {}", root.display());
    match Command::new(&installer_path)
        .arg("--silent")
        .arg("--relaunch")
        .arg("--dir")
        .arg(&root)
        .spawn()
    {
        Ok(_) => {
            crate::tray::remove_icon();
            std::process::exit(0);
        }
        Err(e) => {
            log::error!("не удалось запустить установщик: {e}");
            st.status = "error".to_string();
            st.error = Some(format!("не запустился установщик: {e}"));
            save_state(&st);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_version_parses_standard_and_short_forms() {
        assert_eq!(normalize_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(normalize_version("V1.10.0"), Some((1, 10, 0)));
        assert_eq!(normalize_version("1.2"), Some((1, 2, 0)));
        assert_eq!(normalize_version("1.2.3-rc1"), Some((1, 2, 3)));
        assert_eq!(normalize_version(""), None);
        assert_eq!(normalize_version("v1.2.3.4"), None);
        assert_eq!(normalize_version("abc"), None);
    }

    #[test]
    fn is_newer_compares_numerically() {
        assert!(is_newer("v1.1.0", "1.0.0"));
        assert!(is_newer("v1.10.0", "1.2.0"));
        assert!(is_newer("v2.0.0", "1.9.9"));
        assert!(!is_newer("v1.1.0", "1.1.0"));
        assert!(!is_newer("v1.0.9", "1.1.0"));
        assert!(!is_newer("invalid", "1.0.0"));
    }

    #[test]
    fn parse_release_json_extracts_setup_exe_asset() {
        let sample = r#"{
            "tag_name": "v1.2.0",
            "draft": false,
            "assets": [
                {"name": "notes.txt", "browser_download_url": "https://example.com/notes.txt"},
                {"name": "FreeFlow-Setup.exe", "browser_download_url": "https://example.com/FreeFlow-Setup.exe"}
            ]
        }"#;
        let (ver, url) = parse_release_json(sample).unwrap();
        assert_eq!(ver, "1.2.0");
        assert_eq!(url, "https://example.com/FreeFlow-Setup.exe");
    }

    #[test]
    fn parse_release_json_rejects_draft_or_missing_asset() {
        let draft = r#"{"tag_name":"v1.2.0","draft":true,"assets":[{"name":"FreeFlow-Setup.exe","browser_download_url":"https://x"}]}"#;
        assert!(parse_release_json(draft).is_err());

        let no_exe = r#"{"tag_name":"v1.2.0","draft":false,"assets":[]}"#;
        assert!(parse_release_json(no_exe).is_err());
    }

    #[test]
    fn should_auto_install_only_when_enabled_available_and_idle() {
        assert!(should_auto_install(true, "available", true));
        assert!(!should_auto_install(false, "available", true)); // switched off
        assert!(!should_auto_install(true, "available", false)); // user is dictating
        assert!(!should_auto_install(true, "up_to_date", true));
        assert!(!should_auto_install(true, "error", true));
        assert!(!should_auto_install(true, "downloading", true)); // already running
    }

    #[test]
    fn looks_like_pe_exe_validates_mz_header_and_size() {
        let mut good = vec![0u8; 2048];
        good[0] = b'M';
        good[1] = b'Z';
        assert!(looks_like_pe_exe(&good));

        assert!(!looks_like_pe_exe(b"<html>404</html>"));
        assert!(!looks_like_pe_exe(b"MZ"));
    }
}
