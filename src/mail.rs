//! Sends the sign-in code by email through Brevo's transactional API (free tier, works for any
//! recipient once a single sender address is verified). The API key is compiled in from the
//! GitHub secret `BREVO_API_KEY`; the sender address comes from `BREVO_SENDER`.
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

fn config() -> Option<(String, String)> {
    Some((setting(option_env!("BREVO_API_KEY"), "BREVO_API_KEY")?, setting(option_env!("BREVO_SENDER"), "BREVO_SENDER")?))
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
    let (key, sender) = config().ok_or("Email isn't set up in this build.")?;
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let base = std::env::var("MYSION_MAIL_BASE").unwrap_or_else(|_| "https://api.brevo.com".into());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let body = json!({
        "sender": {"name": "Mysion", "email": sender},
        "to": [{"email": email}],
        "subject": format!("{code} is your Mysion code"),
        "textContent": format!("Your Mysion verification code is {code}\n\nIt expires in 10 minutes. If you didn't try to sign in to Mysion, you can ignore this email."),
        "htmlContent": format!(
            "<div style=\"font-family:Arial,sans-serif;max-width:420px;margin:auto;padding:24px\">\
             <h2 style=\"margin:0 0 8px\">Mysion</h2><p>Your verification code is</p>\
             <p style=\"font-size:34px;font-weight:700;letter-spacing:6px;margin:12px 0\">{code}</p>\
             <p style=\"color:#666\">It expires in 10 minutes. If you didn't try to sign in to Mysion, you can ignore this email.</p></div>"),
    });
    let resp = agent
        .post(&format!("{base}/v3/smtp/email"))
        .header("api-key", &key)
        .header("accept", "application/json")
        .send_json(body)
        .map_err(|e| format!("Could not reach the email service: {e}"))?;
    let status = resp.status();
    let mut text = String::new();
    let _ = resp.into_body().into_reader().read_to_string(&mut text);
    if status.is_success() {
        Ok(())
    } else {
        let msg = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["message"].as_str().map(str::to_owned)).unwrap_or(text);
        Err(format!("The email could not be sent ({}): {}", status.as_u16(), msg.chars().take(200).collect::<String>()))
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
    fn sends_through_brevo_api() {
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
                if t.contains("\"htmlContent\"") && t.ends_with('}') || n == 0 {
                    break;
                }
            }
            seen_tx.send(String::from_utf8_lossy(&got).to_string()).unwrap();
            let _ = write!(s, "HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
        });
        std::env::set_var("MYSION_MAIL_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("BREVO_API_KEY", "key123");
        std::env::set_var("BREVO_SENDER", "noreply@example.com");
        send("me@example.com", "123456").unwrap();
        let req = seen_rx.recv().unwrap();
        assert!(req.contains("/v3/smtp/email") && req.to_lowercase().contains("api-key: key123"));
        assert!(req.contains("me@example.com") && req.contains("123456 is your Mysion code"));
    }
}
