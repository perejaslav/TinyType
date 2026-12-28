use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    /// "ru", "en", "uk" or "auto"
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_true")]
    pub paste: bool,
    #[serde(default = "default_true")]
    pub play_beeps: bool,
    /// Add a trailing space after the inserted dictation text.
    #[serde(default = "default_true")]
    pub trailing_space: bool,
    #[serde(default)]
    pub custom_words: Vec<String>,
    /// Global hotkey in readable form, e.g. "Ctrl+Alt+Space".
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    /// Hotkey behaviour: "toggle" (press to start/stop) or "hold" (hold to talk).
    #[serde(default = "default_mode")]
    pub mode: String,
    /// Worker threads for CPU inference; 0 = auto (up to 4).
    #[serde(default)]
    pub threads: u32,
}

pub fn normalize_mode(mode: &str) -> &'static str {
    if mode.eq_ignore_ascii_case("hold") { "hold" } else { "toggle" }
}

fn default_language() -> String { "ru".into() }
fn default_true() -> bool { true }
fn default_hotkey() -> String { "Ctrl+Alt+Space".into() }
fn default_mode() -> String { "toggle".into() }

impl Default for Config {
    fn default() -> Self {
        Self {
            language: default_language(),
            paste: true,
            play_beeps: true,
            trailing_space: true,
            custom_words: Vec::new(),
            hotkey: default_hotkey(),
            mode: default_mode(),
            threads: 0,
        }
    }
}

/// Portable layout: everything lives next to the executable.
pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

pub fn models_dir() -> PathBuf { app_dir().join("models") }

impl Config {
    pub fn load() -> Self {
        let p = app_dir().join("config.json");
        std::fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = app_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Не удалось создать папку программы: {e}"))?;
        let s = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let path = dir.join("config.json");
        std::fs::write(&path, s)
            .map_err(|e| format!("Не удалось сохранить config.json: {e}"))
    }
}
