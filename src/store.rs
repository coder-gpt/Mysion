//! Tiny JSON persistence: settings + chat history in the app's private data dir.
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::OnceLock};

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Called from the Android entry point with the app's internal data path.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn set_dir(p: PathBuf) {
    let _ = DIR.set(p);
}

fn file() -> PathBuf {
    let dir = DIR.get().cloned().unwrap_or_else(|| {
        let base = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("XDG_DATA_HOME"))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("mysion")
    });
    let _ = std::fs::create_dir_all(&dir);
    dir.join("data.json")
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Settings {
    pub model: String,
    pub light: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Msg {
    pub user: bool,
    pub text: String,
    #[serde(default)]
    pub error: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Chat {
    pub id: u64,
    pub title: String,
    pub messages: Vec<Msg>,
    pub updated: u64,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Data {
    pub settings: Settings,
    pub chats: Vec<Chat>,
}

pub fn load() -> Data {
    std::fs::read_to_string(file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(data: &Data) {
    if let Ok(s) = serde_json::to_string(data) {
        if let Err(e) = std::fs::write(file(), s) {
            log::warn!("could not save data: {e}");
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
