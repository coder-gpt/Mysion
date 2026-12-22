//! Streaming client for Cloudflare Workers AI (REST). Runs on a worker thread.
use std::{
    io::{BufRead, BufReader, Read},
    sync::{atomic::{AtomicBool, Ordering}, mpsc::Sender, Arc},
    time::Duration,
};

use serde_json::{json, Value};

/// (model id, display name, description)
pub const MODELS: &[(&str, &str, &str)] = &[
    ("@cf/meta/llama-3.3-70b-instruct-fp8-fast", "Mysion Pro", "Llama 3.3 70B - best all-rounder"),
    ("@cf/meta/llama-3.1-8b-instruct", "Mysion Fast", "Llama 3.1 8B - quickest replies"),
    ("@cf/mistralai/mistral-small-3.1-24b-instruct", "Mysion Balanced", "Mistral Small 3.1 24B"),
    ("@cf/qwen/qwen2.5-coder-32b-instruct", "Mysion Code", "Qwen 2.5 Coder 32B"),
];

const SYSTEM_PROMPT: &str = "You are Mysion, a sharp, warm and direct AI assistant. Answer clearly \
and concisely, use Markdown when it helps (code blocks with language tags, lists, short headings), \
and be honest when you are unsure.";

pub fn model_name(id: &str) -> &'static str {
    MODELS.iter().find(|m| m.0 == id).map(|m| m.1).unwrap_or(MODELS[0].1)
}

pub enum Event {
    Token(String),
    Done,
    Error(String),
    /// An AI-generated chat title.
    Title(String),
}

/// Credentials are baked in at build time (GitHub Actions secrets), never entered by users.
/// For local desktop development the same names are also read from the environment at runtime.
fn credentials() -> Option<(String, String)> {
    let get = |built: Option<&'static str>, name: &str| {
        built
            .map(str::to_owned)
            .or_else(|| std::env::var(name).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    Some((
        get(option_env!("CLOUDFLARE_ACCOUNT_ID"), "CLOUDFLARE_ACCOUNT_ID")?,
        get(option_env!("CLOUDFLARE_API_TOKEN"), "CLOUDFLARE_API_TOKEN")?,
    ))
}

pub struct Request {
    pub model: String,
    /// (is_user, text)
    pub history: Vec<(bool, String)>,
}

/// Start a streaming completion. Events are tagged with `chat_id` and sent over `tx`;
/// `ctx` is poked so the UI repaints as tokens arrive.
pub fn spawn(
    ctx: eframe::egui::Context,
    chat_id: u64,
    req: Request,
    cancel: Arc<AtomicBool>,
    tx: Sender<(u64, Event)>,
) {
    std::thread::spawn(move || {
        let send = |e: Event| {
            let _ = tx.send((chat_id, e));
            ctx.request_repaint();
        };
        match run(&req, &cancel, &send) {
            Ok(()) => send(Event::Done),
            Err(e) => send(Event::Error(e)),
        }
    });
}

fn endpoint(account_id: &str, model: &str) -> String {
    let base = std::env::var("MYSION_API_BASE").unwrap_or_else(|_| "https://api.cloudflare.com/client/v4".into());
    format!("{base}/accounts/{account_id}/ai/run/{model}")
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

fn run(req: &Request, cancel: &AtomicBool, send: &dyn Fn(Event)) -> Result<(), String> {
    let (account_id, token) = credentials().ok_or_else(|| {
        "This build has no Cloudflare credentials. Add CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN as GitHub secrets and rebuild.".to_string()
    })?;
    // Idempotent: ureq's rustls backend needs a process-wide crypto provider.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut messages = vec![json!({"role": "system", "content": SYSTEM_PROMPT})];
    for (user, text) in &req.history {
        messages.push(json!({"role": if *user { "user" } else { "assistant" }, "content": text}));
    }

    let url = endpoint(&account_id, &req.model);
    let agent = agent(300);

    let resp = agent
        .post(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({"messages": messages, "stream": true, "max_tokens": 2048}))
        .map_err(|e| format!("Could not reach Cloudflare: {e}"))?;

    let status = resp.status();
    let mut reader = resp.into_body().into_reader();

    if !status.is_success() {
        let mut body = String::new();
        let _ = reader.read_to_string(&mut body);
        let detail = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["errors"][0]["message"].as_str().map(str::to_owned))
            .unwrap_or(body);
        return Err(format!("Cloudflare AI error ({}): {}", status.as_u16(), detail.trim()));
    }

    let mut lines = BufReader::new(reader);
    let mut line = String::new();
    let mut got_any = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        line.clear();
        match lines.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Err(format!("Connection lost: {e}")),
        }
        let Some(data) = line.trim().strip_prefix("data:") else { continue };
        let data = data.trim();
        if data == "[DONE]" {
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
        let token = v["response"].as_str().or_else(|| v["choices"][0]["delta"]["content"].as_str());
        if let Some(t) = token.filter(|t| !t.is_empty()) {
            got_any = true;
            send(Event::Token(t.to_owned()));
        }
    }
    if !got_any {
        return Err("No response came back. Try again.".into());
    }
    Ok(())
}

/// Ask a small, fast model for a short chat title. Sends `Event::Title` on success; failures are silent
/// (the chat keeps its fallback title).
pub fn spawn_title(
    ctx: eframe::egui::Context,
    chat_id: u64,
    user: String,
    answer: String,
    tx: Sender<(u64, Event)>,
) {
    std::thread::spawn(move || {
        if let Some(t) = fetch_title(&user, &answer) {
            let _ = tx.send((chat_id, Event::Title(t)));
            ctx.request_repaint();
        }
    });
}

fn fetch_title(user: &str, answer: &str) -> Option<String> {
    let (account_id, token) = credentials()?;
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cut = |s: &str| s.chars().take(300).collect::<String>();
    let body = json!({
        "messages": [
            {"role": "system", "content": "Reply with ONLY a short title (2 to 5 words, no quotes, no trailing punctuation) that summarizes this conversation."},
            {"role": "user", "content": format!("User: {}\nAssistant: {}", cut(user), cut(answer))}
        ],
        "max_tokens": 24
    });
    let resp = agent(30)
        .post(&endpoint(&account_id, MODELS[1].0))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(body)
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut text = String::new();
    resp.into_body().into_reader().read_to_string(&mut text).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let raw = v["result"]["response"]
        .as_str()
        .or_else(|| v["result"]["choices"][0]["message"]["content"].as_str())?;
    clean_title(raw)
}

/// First line, without quotes / markdown / trailing punctuation, capped at 40 chars.
pub fn clean_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_start_matches(|c: char| c == '#' || c == '*' || c.is_whitespace());
    let line = line.strip_prefix("Title:").map(str::trim).unwrap_or(line);
    let line = line.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '“' | '”' | '.' | '!' | ':') || c.is_whitespace());
    if line.is_empty() {
        return None;
    }
    let mut t: String = line.chars().take(40).collect();
    if line.chars().count() > 40 {
        t = t.trim_end().to_owned() + "...";
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc::channel;

    /// Spins up a fake Cloudflare endpoint and checks that tokens stream through.
    #[test]
    fn titles_are_cleaned() {
        assert_eq!(clean_title("\"Borrow Checker Basics\"\n\nextra").as_deref(), Some("Borrow Checker Basics"));
        assert_eq!(clean_title("Title: Weekly plan.").as_deref(), Some("Weekly plan"));
        assert_eq!(clean_title("  ").as_deref(), None);
        assert!(clean_title(&"word ".repeat(30)).unwrap().ends_with("..."));
    }

    #[test]
    fn streams_tokens_from_sse() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = "data: {\"response\":\"Hel\"}\n\ndata: {\"response\":\"lo\"}\n\ndata: [DONE]\n\n";
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}");
        });
        std::env::set_var("MYSION_API_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("CLOUDFLARE_ACCOUNT_ID", "acc");
        std::env::set_var("CLOUDFLARE_API_TOKEN", "tok");
        let (tx, rx) = channel();
        let req = Request { model: MODELS[0].0.into(), history: vec![(true, "hi".into())] };
        let send = |e: Event| tx.send(e).unwrap();
        run(&req, &AtomicBool::new(false), &send).unwrap();
        let text: String = rx.try_iter().filter_map(|e| if let Event::Token(t) = e { Some(t) } else { None }).collect();
        assert_eq!(text, "Hello");
    }
}
