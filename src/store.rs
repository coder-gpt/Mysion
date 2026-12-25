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
    /// Standing instructions sent with every chat ("always answer briefly", ...).
    pub custom_instructions: String,
    /// What the user wants Mysion to know about them.
    pub about_me: String,
    /// "balanced", "concise" or "detailed".
    pub reply_style: String,
    /// Accent colour index (see `theme::ACCENTS`).
    pub accent: u8,
    /// Text size multiplier; 0 means "not set" (1.0).
    pub text_scale: f32,
    /// Supporter models are unlocked until this unix time (honor system after a donation).
    pub supporter_until: u64,
}

impl Settings {
    pub fn scale(&self) -> f32 {
        if self.text_scale < 0.7 { 1.0 } else { self.text_scale.min(1.6) }
    }
    pub fn is_supporter(&self) -> bool {
        self.supporter_until > now()
    }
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

/// Load this user's data. A damaged or unreadable file is never overwritten: it is set aside
/// as `*.corrupt` and the last backup (`*.bak`) is tried, so an update can't silently wipe chats
/// and memories.
pub fn load() -> Data {
    let f = file();
    let bak = f.with_extension("json.bak");
    let Ok(text) = std::fs::read_to_string(&f) else {
        // No main file: maybe it was lost mid-write; fall back to the backup.
        return std::fs::read_to_string(&bak).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    };
    match serde_json::from_str(&text) {
        Ok(d) => d,
        Err(e) => {
            log::warn!("data file unreadable ({e}); keeping a copy and trying the backup");
            let _ = std::fs::copy(&f, f.with_extension("json.corrupt"));
            std::fs::read_to_string(&bak).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        }
    }
}

pub fn save(data: &Data) {
    let Ok(s) = serde_json::to_string(data) else { return };
    let f = file();
    // Keep a backup of the previous version (at most every 2 minutes).
    let bak = f.with_extension("json.bak");
    let stale = std::fs::metadata(&bak)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|e| e.as_secs() > 120)
        .unwrap_or(true);
    if stale && f.exists() {
        let _ = std::fs::copy(&f, &bak);
    }
    // Write to a temp file, then rename, so a crash can't leave half a file.
    let tmp = f.with_extension("json.tmp");
    match std::fs::write(&tmp, s).and_then(|_| std::fs::rename(&tmp, &f)) {
        Ok(()) => {}
        Err(e) => log::warn!("could not save data: {e}"),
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
    fn damaged_data_file_is_not_lost() {
        let tmp = std::env::temp_dir().join(format!("mysion_test_{}", new_id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let _ = DIR.set(tmp);
        set_user("test_corrupt");
        let mut d = Data::default();
        d.memories.push(Memory { id: 1, text: "likes tea".into(), created: 1 });
        save(&d);
        save(&d); // second save keeps a backup of the first
        std::fs::write(file(), "{ not json").unwrap();
        let back = load();
        assert_eq!(back.memories.len(), 1);
        assert!(file().with_extension("json.corrupt").exists());
        set_user("");
    }

    #[test]
    fn supporter_and_scale_defaults() {
        let mut s = Settings::default();
        assert!(!s.is_supporter());
        assert_eq!(s.scale(), 1.0);
        s.supporter_until = now() + 100;
        assert!(s.is_supporter());
        s.text_scale = 9.0;
        assert_eq!(s.scale(), 1.6);
    }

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
