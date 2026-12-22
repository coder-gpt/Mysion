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
    /// An AI-written title has been requested/applied for this chat.
    #[serde(default)]
    pub titled: bool,
}

/// Messages a user may send per calendar month (UTC). Tracked on-device.
pub const MONTHLY_LIMIT: u32 = 300;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Usage {
    /// year * 12 + month0 of the month `count` belongs to
    pub month: u32,
    pub count: u32,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Data {
    pub settings: Settings,
    pub chats: Vec<Chat>,
    pub usage: Usage,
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

/// Current UTC month as `year * 12 + month0` (civil-from-days, no date crate needed).
pub fn month_index() -> u32 {
    let days = (now() / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (doy * 5 + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // 1..=12
    let y = if m <= 2 { y + 1 } else { y };
    (y * 12 + (m - 1)) as u32
}

impl Data {
    /// Messages used so far this month.
    pub fn used(&self) -> u32 {
        if self.usage.month == month_index() { self.usage.count } else { 0 }
    }
    pub fn limit_reached(&self) -> bool {
        self.used() >= MONTHLY_LIMIT
    }
    pub fn count_message(&mut self) {
        let m = month_index();
        if self.usage.month != m {
            self.usage = Usage { month: m, count: 0 };
        }
        self.usage.count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_index_is_sane() {
        // 2026-12-22 -> 2026*12 + 11
        let m = month_index();
        assert!(m >= 2026 * 12 + 11, "got {m}");
    }

    #[test]
    fn usage_rolls_over_and_limits() {
        let mut d = Data::default();
        assert!(!d.limit_reached());
        for _ in 0..MONTHLY_LIMIT {
            d.count_message();
        }
        assert_eq!(d.used(), MONTHLY_LIMIT);
        assert!(d.limit_reached());
        d.usage.month -= 1; // pretend it is last month's tally
        assert_eq!(d.used(), 0);
        assert!(!d.limit_reached());
        d.count_message();
        assert_eq!(d.used(), 1);
    }
}
