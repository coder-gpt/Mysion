//! Self-update: compares this build's version with `<site>/version/android` and, when they differ,
//! downloads `<site>/assets/mysion-universal-arm.apk` so Android can install it.
use std::{io::Read, sync::mpsc::Sender, time::Duration};

use crate::{api::Event, store};

/// GitHub Pages site (published by the workflow; see `site/`).
pub const SITE: &str = "https://coder-gpt.github.io/Mysion";

/// Version baked in by the workflow (`MYSION_VERSION`); "dev" for local builds (never updates).
pub fn current() -> &'static str {
    option_env!("MYSION_VERSION").unwrap_or("dev")
}

fn site() -> String {
    std::env::var("MYSION_SITE").unwrap_or_else(|_| SITE.to_owned())
}

fn http(secs: u64) -> ureq::Agent {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(secs)))
        .build()
        .into()
}

/// A version string looks like `0.3.57`; anything else (an HTML error page, say) is rejected.
pub fn parse_version(body: &str) -> Option<String> {
    let v = body.trim();
    (!v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')).then(|| v.to_owned())
}

fn fetch_latest() -> Option<String> {
    let resp = http(15).get(&format!("{}/version/android", site())).call().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut body = String::new();
    resp.into_body().into_reader().take(256).read_to_string(&mut body).ok()?;
    parse_version(&body)
}

/// Ask the site for the newest version; sends `Event::UpdateInfo(version)` only when it differs.
pub fn spawn_check(ctx: eframe::egui::Context, tx: Sender<(u64, Event)>) {
    if current() == "dev" || crate::platform::is_store_build() {
        return;
    }
    std::thread::spawn(move || {
        if let Some(latest) = fetch_latest() {
            if latest != current() {
                let _ = tx.send((0, Event::UpdateInfo(latest)));
                ctx.request_repaint();
            }
        }
    });
}

pub fn spawn_download(ctx: eframe::egui::Context, tx: Sender<(u64, Event)>) {
    std::thread::spawn(move || {
        let r = download();
        let _ = tx.send((0, Event::UpdateReady(r)));
        ctx.request_repaint();
    });
}

fn download() -> Result<String, String> {
    let dir = store::dir().join("updates");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("mysion.apk");
    let resp = http(900).get(&format!("{}/assets/mysion-universal-arm.apk", site())).call().map_err(|e| format!("Could not reach the update site: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("The update file could not be downloaded ({}).", resp.status().as_u16()));
    }
    let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let n = std::io::copy(&mut resp.into_body().into_reader(), &mut out).map_err(|e| format!("Download interrupted: {e}"))?;
    let mut magic = [0u8; 2];
    let ok = std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && &magic == b"PK";
    if n < 100_000 || !ok {
        return Err("The downloaded file is not a valid app package.".into());
    }
    Ok(path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing() {
        assert_eq!(parse_version(" 0.3.57\n").as_deref(), Some("0.3.57"));
        assert!(parse_version("<html>404</html>").is_none());
        assert!(parse_version("").is_none());
    }
}
