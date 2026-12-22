//! Local email + password accounts. Credentials never leave the phone: a salted PBKDF2-SHA256
//! hash is kept in `accounts.json`. There is no server, so there is no password reset.
use serde::{Deserialize, Serialize};

use crate::store::{self, Account};

const ROUNDS: u32 = 120_000;

#[derive(Serialize, Deserialize, Clone, Default)]
struct Entry {
    email: String,
    salt: String,
    hash: String,
}

fn file() -> std::path::PathBuf {
    store::dir().join("accounts.json")
}

fn load() -> Vec<Entry> {
    std::fs::read_to_string(file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn derive(password: &str, salt: &[u8]) -> Vec<u8> {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, ROUNDS, &mut out);
    out.to_vec()
}

pub fn normalize(email: &str) -> String {
    email.trim().to_lowercase()
}

fn valid_email(e: &str) -> bool {
    let Some((user, host)) = e.split_once('@') else { return false };
    !user.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !e.contains(char::is_whitespace)
}

fn account(email: &str) -> Account {
    Account { email: email.to_owned(), name: email.split('@').next().unwrap_or("").to_owned(), photo: String::new(), guest: false }
}

/// Validate a sign-up (format, password length, email not taken) without creating it yet.
pub fn check_new(email: &str, password: &str) -> Result<Account, String> {
    let email = normalize(email);
    if !valid_email(&email) {
        return Err("Enter a valid email address.".into());
    }
    if password.chars().count() < 6 {
        return Err("Use a password with at least 6 characters.".into());
    }
    if load().iter().any(|e| e.email == email) {
        return Err("An account with this email already exists. Sign in instead.".into());
    }
    Ok(account(&email))
}

pub fn create(email: &str, password: &str) -> Result<Account, String> {
    let email = normalize(email);
    if !valid_email(&email) {
        return Err("Enter a valid email address.".into());
    }
    if password.chars().count() < 6 {
        return Err("Use a password with at least 6 characters.".into());
    }
    let mut all = load();
    if all.iter().any(|e| e.email == email) {
        return Err("An account with this email already exists. Sign in instead.".into());
    }
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|_| "Could not create a secure salt.".to_string())?;
    all.push(Entry { email: email.clone(), salt: hex(&salt), hash: hex(&derive(password, &salt)) });
    let json = serde_json::to_string(&all).map_err(|e| e.to_string())?;
    std::fs::write(file(), json).map_err(|e| format!("Could not save the account: {e}"))?;
    Ok(account(&email))
}

pub fn login(email: &str, password: &str) -> Result<Account, String> {
    let email = normalize(email);
    let bad = || "Wrong email or password.".to_string();
    let entry = load().into_iter().find(|e| e.email == email).ok_or_else(bad)?;
    let salt: Vec<u8> = (0..entry.salt.len() / 2).filter_map(|i| u8::from_str_radix(&entry.salt[i * 2..i * 2 + 2], 16).ok()).collect();
    let got = hex(&derive(password, &salt));
    // constant-time compare
    let same = got.len() == entry.hash.len() && got.bytes().zip(entry.hash.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    if same { Ok(account(&email)) } else { Err(bad()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_then_login() {
        store::set_dir(std::env::temp_dir().join(format!("mysion_auth_{}", std::process::id())));
        assert!(create("bad", "secret1").is_err());
        assert!(create("a@b.co", "123").is_err());
        let a = create(" Me@Example.com ", "hunter22").unwrap();
        assert_eq!(a.email, "me@example.com");
        assert!(create("me@example.com", "other-pass").is_err());
        assert!(login("ME@example.com", "hunter22").is_ok());
        assert!(login("me@example.com", "wrong").is_err());
        assert!(login("nobody@example.com", "hunter22").is_err());
        let raw = std::fs::read_to_string(file()).unwrap();
        assert!(!raw.contains("hunter22"));
    }
}
