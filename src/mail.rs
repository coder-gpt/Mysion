//! Sends the sign-in code by email through EmailJS (https://www.emailjs.com). The IDs/keys are
//! compiled in from the GitHub secrets EMAILJS_SERVICE_ID, EMAILJS_TEMPLATE_ID, EMAILJS_PUBLIC_KEY
//! and (recommended) EMAILJS_PRIVATE_KEY. The template receives `to_email` and `code`.
use std::{io::Read, sync::mpsc::Sender, time::Duration};

use serde_json::{json, Value};

use crate::api::Event;

fn setting(built: Option<&'static str>, name: &str) -> Option<String> {
    built
        .map(str::to_owned)
        .or_else(|| std::env::var(name).ok())
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

struct Config {
    service: String,
    template: String,
    public_key: String,
    private_key: Option<String>,
}

fn config() -> Option<Config> {
    Some(Config {
        service: setting(option_env!("EMAILJS_SERVICE_ID"), "EMAILJS_SERVICE_ID")?,
        template: setting(option_env!("EMAILJS_TEMPLATE_ID"), "EMAILJS_TEMPLATE_ID")?,
        public_key: setting(option_env!("EMAILJS_PUBLIC_KEY"), "EMAILJS_PUBLIC_KEY")?,
        private_key: setting(option_env!("EMAILJS_PRIVATE_KEY"), "EMAILJS_PRIVATE_KEY"),
    })
}

pub fn configured() -> bool {
    config().is_some()
}

/// A random 6-digit code.
pub fn new_code() -> String {
    let mut b = [0u8; 4];
    let _ = getrandom::getrandom(&mut b);
    format!("{:06}", u32::from_le_bytes(b) % 1_000_000)
}

pub fn spawn_send(ctx: eframe::egui::Context, email: String, code: String, tx: Sender<(u64, Event)>) {
    std::thread::spawn(move || {
        let r = send(&email, &code);
        let _ = tx.send((0, Event::Mail(r)));
        ctx.request_repaint();
    });
}

fn send(email: &str, code: &str) -> Result<(), String> {
    let cfg = config().ok_or("Email isn't set up in this build.")?;
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let base = std::env::var("MYSION_MAIL_BASE").unwrap_or_else(|_| "https://api.emailjs.com".into());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut body = json!({
        "service_id": cfg.service,
        "template_id": cfg.template,
        "user_id": cfg.public_key,
        "template_params": {"to_email": email, "email": email, "code": code, "app_name": "Mysion"},
    });
    if let Some(k) = cfg.private_key {
        body["accessToken"] = Value::String(k);
    }
    let resp = agent
        .post(&format!("{base}/api/v1.0/email/send"))
        .send_json(body)
        .map_err(|e| format!("Could not reach the email service: {e}"))?;
    let status = resp.status();
    let mut text = String::new();
    let _ = resp.into_body().into_reader().read_to_string(&mut text);
    if status.is_success() {
        Ok(())
    } else {
        let hint = if text.contains("non-browser") { " Turn on \"Allow EmailJS API for non-browser applications\" in your EmailJS account security settings." } else { "" };
        Err(format!("The email could not be sent ({}): {}{hint}", status.as_u16(), text.chars().take(200).collect::<String>()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn codes_have_six_digits() {
        for _ in 0..50 {
            let c = new_code();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|x| x.is_ascii_digit()));
        }
    }

    #[test]
    fn sends_through_emailjs_api() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 16384];
            let mut got = Vec::new();
            loop {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got).to_string();
                if t.contains("\"template_params\"") && t.ends_with('}') || n == 0 {
                    break;
                }
            }
            seen_tx.send(String::from_utf8_lossy(&got).to_string()).unwrap();
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK");
        });
        std::env::set_var("MYSION_MAIL_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("EMAILJS_SERVICE_ID", "service_x");
        std::env::set_var("EMAILJS_TEMPLATE_ID", "template_y");
        std::env::set_var("EMAILJS_PUBLIC_KEY", "pub123");
        std::env::set_var("EMAILJS_PRIVATE_KEY", "priv456");
        send("me@example.com", "123456").unwrap();
        let req = seen_rx.recv().unwrap();
        assert!(req.contains("/api/v1.0/email/send"));
        for want in ["service_x", "template_y", "pub123", "priv456", "me@example.com", "123456"] {
            assert!(req.contains(want), "missing {want}");
        }
    }
}
