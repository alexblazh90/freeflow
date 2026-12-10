use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Legacy single hotkey + mode (kept for migration; superseded by `shortcuts`).
    #[serde(default = "d_hotkey")]
    pub hotkey: String,
    /// "hold" (record while held) or "toggle" (press to start, press again to stop).
    #[serde(default = "d_mode")]
    pub record_mode: String,
    /// Wispr-style separate shortcuts: push-to-talk (hold) and hands-free (toggle),
    /// each independently bindable. Empty string = unbound.
    #[serde(default)]
    pub shortcuts: Shortcuts,
    #[serde(default = "d_lang")]
    pub language: String,
    #[serde(default)]
    pub asr: Endpoint,
    #[serde(default)]
    pub llm: Llm,
    #[serde(default)]
    pub insert: Insert,
    #[serde(default)]
    pub dictionary: Vec<String>,
    /// Text auto-replacements applied after cleanup ("мой адрес" → full address).
    #[serde(default)]
    pub snippets: Vec<Snippet>,
    /// Per-app behaviour, matched by foreground exe name at record start.
    #[serde(default)]
    pub app_rules: Vec<AppRule>,
    #[serde(default = "d_true")]
    pub sounds: bool,
    /// Pause other apps' media (music, video) while recording; resume after.
    #[serde(default = "d_true")]
    pub pause_media: bool,
    /// Sound pack folder name under assets/sounds; "default" = the root pack.
    #[serde(default = "d_sound_pack")]
    pub sound_pack: String,
    /// "web" (WebView2, Wispr visuals) or "gdi" (lightweight fallback renderer).
    #[serde(default = "d_island_renderer")]
    pub island_renderer: String,
    /// Show the floating island at all times (Wispr's "Show Flow Bar"). When
    /// false the island stays hidden. Applied on restart.
    #[serde(default = "d_true")]
    pub show_island: bool,
    #[serde(default = "d_min_record")]
    pub min_record_ms: u64,
    /// Pre-roll: keep this many ms of audio captured BEFORE the hotkey so the
    /// first word isn't clipped. 0 = off (mic opens only while recording).
    /// Any value > 0 keeps the mic open continuously (audio stays in RAM).
    #[serde(default)]
    pub pre_roll_ms: u64,
    /// Install new versions automatically (only while idle). On by default.
    #[serde(default = "d_true")]
    pub auto_update: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoint {
    #[serde(default = "d_asr_url")]
    pub base_url: String,
    #[serde(default = "d_asr_model")]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Llm {
    #[serde(default = "d_true")]
    pub enabled: bool,
    #[serde(default = "d_llm_url")]
    pub base_url: String,
    #[serde(default = "d_llm_model")]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Shortcuts {
    /// Hold-to-talk combo (record while held). Empty = unbound.
    #[serde(default)]
    pub push_to_talk: String,
    /// Hands-free combo (press to start, press again to stop). Empty = unbound.
    #[serde(default)]
    pub hands_free: String,
    /// Resume music in the browser (Chrome/Vivaldi) on demand, bypassing whatever
    /// app Windows currently routes hardware media keys to. Empty = unbound.
    #[serde(default)]
    pub play_music: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snippet {
    pub trigger: String,
    pub replacement: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRule {
    /// Substring matched (case-insensitive) against the foreground exe name,
    /// e.g. "code.exe" or "terminal".
    pub process_match: String,
    /// Skip LLM cleanup — insert the raw transcript verbatim.
    #[serde(default)]
    pub verbatim: bool,
    /// Override the cleanup system prompt for this app (ignored if verbatim).
    #[serde(default)]
    pub custom_prompt: Option<String>,
}

impl Config {
    /// Effective key bindings as (combo, is_toggle). Uses `shortcuts` when set,
    /// else migrates from the legacy single `hotkey` + `record_mode`.
    pub fn bindings(&self) -> Vec<(String, bool)> {
        let ptt = self.shortcuts.push_to_talk.trim();
        let hf = self.shortcuts.hands_free.trim();
        if !ptt.is_empty() || !hf.is_empty() {
            let mut v = Vec::new();
            if !ptt.is_empty() {
                v.push((ptt.to_string(), false));
            }
            if !hf.is_empty() {
                v.push((hf.to_string(), true));
            }
            v
        } else if !self.hotkey.trim().is_empty() {
            vec![(self.hotkey.trim().to_string(), self.record_mode == "toggle")]
        } else {
            Vec::new()
        }
    }

    /// First app-rule whose `process_match` is a substring of `app` (both lowercased).
    pub fn rule_for<'a>(&'a self, app: &str) -> Option<&'a AppRule> {
        let app = app.to_lowercase();
        self.app_rules.iter().find(|r| {
            let m = r.process_match.trim().to_lowercase();
            !m.is_empty() && app.contains(&m)
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Insert {
    #[serde(default = "d_insert_mode")]
    pub mode: String,
    #[serde(default = "d_true")]
    pub restore_clipboard: bool,
    #[serde(default = "d_restore_delay")]
    pub restore_delay_ms: u64,
}

fn d_hotkey() -> String { "RightCtrl".into() }
fn d_mode() -> String { "hold".into() }
fn d_lang() -> String { "ru".into() }
fn d_asr_url() -> String { "http://127.0.0.1:8123/v1".into() }
fn d_llm_url() -> String { "http://127.0.0.1:11434/v1".into() }
fn d_asr_model() -> String { "local-whisper".into() }
fn d_llm_model() -> String { "qwen2.5:7b-instruct".into() }
fn d_insert_mode() -> String { "paste".into() }
fn d_sound_pack() -> String { "default".into() }
fn d_island_renderer() -> String { "web".into() }
fn d_true() -> bool { true }
fn d_min_record() -> u64 { 350 }
fn d_restore_delay() -> u64 { 300 }

impl Default for Endpoint {
    fn default() -> Self { Self { base_url: d_asr_url(), model: d_asr_model(), api_key: String::new() } }
}
impl Default for Llm {
    fn default() -> Self { Self { enabled: true, base_url: d_llm_url(), model: d_llm_model(), api_key: String::new() } }
}
impl Default for Insert {
    fn default() -> Self { Self { mode: d_insert_mode(), restore_clipboard: true, restore_delay_ms: d_restore_delay() } }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: d_hotkey(),
            record_mode: d_mode(),
            language: d_lang(),
            shortcuts: Shortcuts::default(),
            asr: Endpoint::default(),
            llm: Llm::default(),
            insert: Insert::default(),
            dictionary: Vec::new(),
            snippets: Vec::new(),
            app_rules: Vec::new(),
            sounds: true,
            pause_media: true,
            sound_pack: d_sound_pack(),
            island_renderer: d_island_renderer(),
            show_island: true,
            min_record_ms: d_min_record(),
            pre_roll_ms: 0,
            auto_update: true,
        }
    }
}

impl Llm {
    /// Groq uses one key for both ASR and chat; fall back to the ASR key when the
    /// LLM key is left blank so cleanup works without duplicating the secret.
    pub fn key_or<'a>(&'a self, asr_key: &'a str) -> &'a str {
        if self.api_key.trim().is_empty() { asr_key } else { &self.api_key }
    }
}

/// %APPDATA%\freeflow — same directory the previous build used.
pub fn config_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("freeflow")
}

/// FreeFlow project root, found by walking up from the running exe until we hit
/// a folder that looks like the root (has launch-freeflow.vbs or assets/). Works
/// whether the exe sits in target/<profile>/ or was relocated next to the root.
pub fn app_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors() {
            if dir.join("launch-freeflow.vbs").exists() || dir.join("assets").is_dir() {
                return dir.to_path_buf();
            }
        }
        // Fallback to the historical fixed layout: exe → profile → target → root.
        if let Some(root) = exe.ancestors().nth(3) {
            return root.to_path_buf();
        }
    }
    PathBuf::from(".")
}

/// assets/ folder shipped alongside the app (sounds, lottie, fonts, island).
pub fn assets_dir() -> PathBuf {
    app_root().join("assets")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(m: &str, verbatim: bool) -> AppRule {
        AppRule { process_match: m.into(), verbatim, custom_prompt: None }
    }

    #[test]
    fn rule_for_matches_case_insensitive_substring() {
        let mut cfg = Config::default();
        cfg.app_rules = vec![rule("terminal", true), rule("Code.exe", false)];
        assert!(cfg.rule_for("WindowsTerminal.exe").unwrap().verbatim);
        assert!(!cfg.rule_for("code.exe").unwrap().verbatim);
        assert!(cfg.rule_for("notepad.exe").is_none());
    }

    #[test]
    fn rule_for_ignores_blank_match() {
        let mut cfg = Config::default();
        cfg.app_rules = vec![rule("  ", true)];
        assert!(cfg.rule_for("anything.exe").is_none());
    }
}

/// Load config; if the file is missing, write defaults and return them.
pub fn load() -> Config {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Config>(&text) {
            Ok(cfg) => cfg,
            Err(e) => {
                log::error!("config parse error ({e}), using defaults");
                Config::default()
            }
        },
        Err(_) => {
            let cfg = Config::default();
            let _ = std::fs::create_dir_all(config_dir());
            if let Ok(text) = serde_json::to_string_pretty(&cfg) {
                let _ = std::fs::write(&path, text);
            }
            log::info!("config not found, wrote defaults to {}", path.display());
            cfg
        }
    }
}
