//! Tiny JSON persistence: account, settings, chats, memories and usage in the app's private data dir.
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

static DIR: OnceLock<PathBuf> = OnceLock::new();
static USER: Mutex<String> = Mutex::new(String::new());
static COUNTER: AtomicU64 = AtomicU64::new(1);

/// Called from the Android entry point with the app's internal data path.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn set_dir(p: PathBuf) {
    let _ = DIR.set(p);
}

/// The app's private data directory (created on demand).
pub fn dir() -> PathBuf {
    let dir = DIR.get().cloned().unwrap_or_else(|| {
        let base = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("XDG_DATA_HOME"))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("mysion")
    });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// One-time wipe of everything stored on the device (accounts, chats, memories, usage limits,
/// media). Runs once per `tag`; later launches leave the data alone.
pub fn reset_once(tag: &str) {
    let d = dir();
    let marker = d.join(format!(".reset_{tag}"));
    if marker.exists() {
        return;
    }
    if let Ok(rd) = std::fs::read_dir(&d) {
        for e in rd.flatten() {
            let p = e.path();
            if e.file_name().to_string_lossy().starts_with(".reset_") {
                continue;
            }
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    let _ = std::fs::write(marker, "done");
}

/// A process-unique id (time-based, so ids stay unique across launches).
pub fn new_id() -> u64 {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    t.wrapping_mul(1000).wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed) % 1000)
}

// ---------------------------------------------------------------------------------------------
// Account
// ---------------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Account {
    pub email: String,
    pub name: String,
    pub photo: String,
    pub guest: bool,
}

impl Account {
    pub fn guest() -> Self {
        Account { guest: true, name: "Guest".into(), ..Default::default() }
    }
    /// Filesystem-safe key; empty for guests (they use the original `data.json`).
    pub fn key(&self) -> String {
        if self.guest || self.email.is_empty() {
            return String::new();
        }
        self.email
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect()
    }
    pub fn display(&self) -> String {
        if !self.name.is_empty() {
            self.name.clone()
        } else if !self.email.is_empty() {
            self.email.clone()
        } else {
            "Guest".into()
        }
    }
}

fn account_file() -> PathBuf {
    dir().join("account.json")
}

pub fn load_account() -> Option<Account> {
    let s = std::fs::read_to_string(account_file()).ok()?;
    serde_json::from_str(&s).ok()
}

pub fn save_account(a: &Account) {
    if let Ok(s) = serde_json::to_string(a) {
        let _ = std::fs::write(account_file(), s);
    }
}

pub fn clear_account() {
    let _ = std::fs::remove_file(account_file());
}

/// Select whose data `load`/`save` use. A first-time signed-in user inherits the guest history.
pub fn set_user(key: &str) {
    *USER.lock().unwrap() = key.to_owned();
    if !key.is_empty() {
        let mine = file();
        let legacy = dir().join("data.json");
        if !mine.exists() && legacy.exists() {
            let _ = std::fs::copy(legacy, mine);
        }
    }
}

fn file() -> PathBuf {
    let key = USER.lock().unwrap().clone();
    if key.is_empty() {
        dir().join("data.json")
    } else {
        dir().join(format!("data_{key}.json"))
    }
}

// ---------------------------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Settings {
    pub model: String,
    pub light: bool,
}

/// A file attached by the user, or an image/video the AI generated.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Attachment {
    /// "image", "video" or "doc"
    pub kind: String,
    pub path: String,
    pub name: String,
    pub mime: String,
    /// Preview image (video thumbnail / contact sheet); empty for images and documents.
    pub thumb: String,
    pub generated: bool,
    /// What the AI saw/read: image description, video frames description, document text, or the generation prompt.
    pub desc: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Msg {
    pub id: u64,
    pub user: bool,
    pub text: String,
    pub error: bool,
    pub atts: Vec<Attachment>,
    /// "image" / "video" / "edit" while a generation job for this message is running.
    #[serde(skip)]
    pub pending: Option<String>,
}

impl Msg {
    pub fn new(user: bool, text: impl Into<String>) -> Self {
        Msg { id: new_id(), user, text: text.into(), ..Default::default() }
    }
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

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Memory {
    pub id: u64,
    pub text: String,
    pub created: u64,
}

/// Messages a user may send per calendar month (UTC). Tracked on-device.
pub const MONTHLY_LIMIT: u32 = 300;
pub const IMAGE_LIMIT: u32 = 20;
pub const MEMORY_LIMIT: usize = 200;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Usage {
    /// year * 12 + month0 of the month the counts belong to
    pub month: u32,
    pub count: u32,
    pub images: u32,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Data {
    pub settings: Settings,
    pub chats: Vec<Chat>,
    pub usage: Usage,
    pub memories: Vec<Memory>,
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
    fn current(&self) -> bool {
        self.usage.month == month_index()
    }
    /// Messages used so far this month.
    pub fn used(&self) -> u32 {
        if self.current() { self.usage.count } else { 0 }
    }
    pub fn images_used(&self) -> u32 {
        if self.current() { self.usage.images } else { 0 }
    }
    pub fn limit_reached(&self) -> bool {
        self.used() >= MONTHLY_LIMIT
    }
    pub fn images_left(&self) -> u32 {
        IMAGE_LIMIT.saturating_sub(self.images_used())
    }
    fn roll(&mut self) {
        let m = month_index();
        if self.usage.month != m {
            self.usage = Usage { month: m, ..Default::default() };
        }
    }
    pub fn count_message(&mut self) {
        self.roll();
        self.usage.count += 1;
    }
    pub fn count_image(&mut self) {
        self.roll();
        self.usage.images += 1;
    }
    /// Give a generation back when the job failed.
    pub fn refund(&mut self, kind: &str) {
        self.roll();
        let _ = kind;
        self.usage.images = self.usage.images.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_index_is_sane() {
        let m = month_index();
        assert!(m >= 2026 * 12 + 11, "got {m}");
    }

    #[test]
    fn message_usage_rolls_over_and_limits() {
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

    #[test]
    fn image_limits() {
        let mut d = Data::default();
        assert_eq!(d.images_left(), 20);
        for _ in 0..20 {
            d.count_image();
        }
        assert_eq!(d.images_left(), 0);
        d.refund("image");
        assert_eq!(d.images_left(), 1);
        d.usage.month -= 1;
        assert_eq!(d.images_left(), 20);
    }

    #[test]
    fn account_keys() {
        let a = Account { email: "Jane.Doe@Gmail.com".into(), ..Default::default() };
        assert_eq!(a.key(), "jane_doe_gmail_com");
        assert_eq!(Account::guest().key(), "");
    }

    #[test]
    fn ids_are_unique() {
        let a = new_id();
        let b = new_id();
        assert_ne!(a, b);
    }
}
