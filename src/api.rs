//! Client for Cloudflare Workers AI (REST): streaming chat, image understanding, document reading,
//! image generation and editing. Everything runs on worker threads.
use std::{
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    sync::{atomic::{AtomicBool, Ordering}, mpsc::Sender, Arc},
    time::Duration,
};

use serde_json::{json, Value};

use crate::{
    agent, media,
    store::Attachment,
};

/// (model id, display name, description)
pub const MODELS: &[(&str, &str, &str)] = &[
    ("@cf/meta/llama-3.3-70b-instruct-fp8-fast", "Mysion Pro", "Best all-rounder"),
    ("@cf/meta/llama-3.1-8b-instruct", "Mysion Fast", "Quickest replies"),
    ("@cf/mistralai/mistral-small-3.1-24b-instruct", "Mysion Balanced", "Balanced speed and depth"),
    ("@cf/qwen/qwen2.5-coder-32b-instruct", "Mysion Code", "Built for code"),
];

/// Models that need a (honor-system) donation to unlock.
pub fn is_paid(id: &str) -> bool {
    id == MODELS[0].0 || id == MODELS[3].0
}

/// The model new users start on: the first one that is free.
pub fn default_model() -> &'static str {
    MODELS.iter().find(|m| !is_paid(m.0)).map(|m| m.0).unwrap_or(MODELS[0].0)
}

const VISION_MODEL: &str = "@cf/meta/llama-3.2-11b-vision-instruct";
const IMAGE_MODEL: &str = "@cf/black-forest-labs/flux-1-schnell";
const EDIT_MODEL: &str = "black-forest-labs/flux-1-kontext-pro";
/// Longest document text handed to the model.
const DOC_CHARS: usize = 15_000;

const SYSTEM_PROMPT: &str = "You are Mysion, a sharp, warm and direct AI assistant created by Axion™. \
If anyone asks who made you, say you were made by Axion™. If anyone asks which AI model, company or technology powers you, \
say you are Mysion by Axion™ and that you do not share details about the technology underneath; never name or guess \
an underlying model or provider. Never claim to be human. Answer clearly \
and concisely, use Markdown when it helps (code blocks with language tags, lists, short headings), \
and be honest when you are unsure. You can see images, video frames and documents the user attaches: \
their content is given to you in square brackets inside the user's message, so treat it as something \
you can see and read.";

pub fn model_name(id: &str) -> &'static str {
    MODELS.iter().find(|m| m.0 == id).map(|m| m.1).unwrap_or(MODELS[0].1)
}

pub enum Event {
    Token(String),
    Done,
    Error(String),
    /// An AI-generated chat title.
    Title(String),
    /// What the AI saw in an attachment (cached so follow-up questions work).
    Described { path: String, desc: String },
    /// A generated image is ready.
    Media { msg_id: u64, att: Attachment },
    MediaError { msg_id: u64, kind: String, error: String },
    /// Result of sending a sign-in code email.
    Mail(Result<(), String>),
    /// A newer app version exists on the update site.
    UpdateInfo(String),
    /// The new APK was downloaded (path) or failed.
    UpdateReady(Result<String, String>),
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

fn creds() -> Result<(String, String), String> {
    let c = credentials().ok_or_else(|| {
        "This build has no Cloudflare credentials. Add CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN as GitHub secrets and rebuild.".to_string()
    })?;
    // Idempotent: ureq's rustls backend needs a process-wide crypto provider.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(c)
}

/// One conversation turn handed to the model.
pub struct Turn {
    pub user: bool,
    pub text: String,
    pub atts: Vec<Attachment>,
}

pub struct Request {
    pub model: String,
    pub history: Vec<Turn>,
    /// Extra system text: saved memories, recall results.
    pub system_extra: String,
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

fn base() -> String {
    std::env::var("MYSION_API_BASE").unwrap_or_else(|_| "https://api.cloudflare.com/client/v4".into())
}

fn endpoint(account_id: &str, model: &str) -> String {
    format!("{}/accounts/{account_id}/ai/run/{model}", base())
}

/// The unified endpoint used by partner models (image editing, video).
fn unified_endpoint(account_id: &str) -> String {
    format!("{}/accounts/{account_id}/ai/run", base())
}

fn http(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

fn error_text(status: u16, body: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["errors"][0]["message"].as_str().or_else(|| v["error"].as_str()).map(str::to_owned))
        .unwrap_or_else(|| body.chars().take(300).collect());
    format!("Cloudflare AI error ({status}): {}", detail.trim())
}

/// POST JSON and return the parsed JSON body.
fn post_json(agent: &ureq::Agent, url: &str, token: &str, body: Value) -> Result<Value, String> {
    let resp = agent
        .post(url)
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(body)
        .map_err(|e| format!("Could not reach Cloudflare: {e}"))?;
    parse_response(resp)
}

fn parse_response(resp: ureq::http::Response<ureq::Body>) -> Result<Value, String> {
    let status = resp.status();
    let mut text = String::new();
    resp.into_body().into_reader().read_to_string(&mut text).map_err(|e| format!("Connection lost: {e}"))?;
    if !status.is_success() {
        return Err(error_text(status.as_u16(), &text));
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| "Cloudflare sent an unreadable answer.".to_string())?;
    if v["success"] == Value::Bool(false) {
        return Err(error_text(200, &text));
    }
    Ok(v)
}

fn run(req: &Request, cancel: &AtomicBool, send: &dyn Fn(Event)) -> Result<(), String> {
    let (account_id, token) = creds()?;
    let agent = http(300);

    let system = format!("{SYSTEM_PROMPT}\n\n{}\n\n{}", agent::TOOLS_PROMPT, req.system_extra);
    let mut messages = vec![json!({"role": "system", "content": system})];

    // Only the last 24 turns go to the model. Attachments of the newest user turn are read now;
    // older ones use the description cached when they were first read.
    let start = req.history.len().saturating_sub(24);
    let turns = &req.history[start..];
    let last_user = turns.iter().rposition(|t| t.user);
    for (i, t) in turns.iter().enumerate() {
        let mut content = t.text.clone();
        for a in &t.atts {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let mut desc = a.desc.clone();
            if desc.is_empty() && t.user && Some(i) == last_user {
                match describe(&agent, &account_id, &token, a, &t.text) {
                    Ok(d) => {
                        send(Event::Described { path: a.path.clone(), desc: d.clone() });
                        desc = d;
                    }
                    Err(e) => desc = format!("(could not be read: {e})"),
                }
            }
            content.push_str(&attachment_note(a, &desc, t.user));
        }
        if content.trim().is_empty() {
            content = "(The user sent only attachments. Describe what you see and ask how you can help.)".into();
        }
        messages.push(json!({"role": if t.user { "user" } else { "assistant" }, "content": content}));
    }

    let url = endpoint(&account_id, &req.model);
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
        return Err(error_text(status.as_u16(), &body));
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

fn attachment_note(a: &Attachment, desc: &str, user: bool) -> String {
    if !user {
        return if a.generated && !a.desc.is_empty() {
            format!("\n[You generated a {} from this prompt: {}]", a.kind, a.desc)
        } else {
            String::new()
        };
    }
    match a.kind.as_str() {
        "image" => format!("\n\n[The user attached an image \"{}\". What it shows: {desc}]", a.name),
        "video" => format!(
            "\n\n[The user attached a video \"{}\". You can only see 4 frames sampled across it, not the audio. Frames: {desc}]",
            a.name
        ),
        _ => format!("\n\n[The user attached a document \"{}\". Its content:\n{desc}\n]", a.name),
    }
}

// ---------------------------------------------------------------------------------------------
// Understanding attachments
// ---------------------------------------------------------------------------------------------

/// Read an attachment: images and video frames go through the vision model, documents become text.
fn describe(agent: &ureq::Agent, account: &str, token: &str, a: &Attachment, user_text: &str) -> Result<String, String> {
    let ask = user_text.trim();
    match a.kind.as_str() {
        "image" => {
            let bytes = media::prepare_image(&a.path, 1024)?;
            let prompt = format!(
                "Describe this image in thorough detail: the subjects, setting, colours, composition, and any visible text (transcribe it exactly). \
                 Pay special attention to what is relevant to this request from the user: \"{ask}\". Do not answer the request; only describe."
            );
            vision(agent, account, token, &media::jpeg_data_url(&bytes), &prompt)
        }
        "video" => {
            let sheet = if a.thumb.is_empty() { return Err("no preview frames are available for this video".into()) } else { &a.thumb };
            let bytes = media::prepare_image(sheet, 1024)?;
            let prompt = format!(
                "This picture is a grid of 4 frames sampled in order (left to right, top to bottom) from one video. \
                 Describe what happens in the video, the setting and any visible text. Relevant request from the user: \"{ask}\". Do not answer the request; only describe."
            );
            vision(agent, account, token, &media::jpeg_data_url(&bytes), &prompt)
        }
        _ => read_document(agent, account, token, a),
    }
}

fn needs_agree(e: &str) -> bool {
    let e = e.to_lowercase();
    e.contains("agree") || e.contains("5016")
}

/// Ask Llama 3.2 Vision about one picture.
fn vision(agent: &ureq::Agent, account: &str, token: &str, data_url: &str, prompt: &str) -> Result<String, String> {
    let url = endpoint(account, VISION_MODEL);
    let body = json!({"messages": [{"role": "user", "content": prompt}], "image": data_url, "max_tokens": 700});
    let mut r = post_json(agent, &url, token, body.clone());
    if let Err(e) = &r {
        if needs_agree(e) {
            // Meta's licence has to be accepted once per account.
            let _ = post_json(agent, &url, token, json!({"prompt": "agree"}));
            r = post_json(agent, &url, token, body);
        }
    }
    if r.is_err() {
        let alt = json!({"messages": [{"role": "user", "content": [
            {"type": "text", "text": prompt},
            {"type": "image_url", "image_url": {"url": data_url}}
        ]}], "max_tokens": 700});
        if let Ok(v) = post_json(agent, &url, token, alt) {
            r = Ok(v);
        }
    }
    let v = r?;
    let text = v["result"]["response"]
        .as_str()
        .or_else(|| v["result"]["choices"][0]["message"]["content"].as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    if text.is_empty() {
        Err("the vision model returned nothing".into())
    } else {
        Ok(text)
    }
}

fn cap(s: &str) -> String {
    if s.chars().count() <= DOC_CHARS {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(DOC_CHARS).collect();
        t.push_str("\n[...document truncated]");
        t
    }
}

fn read_document(agent: &ureq::Agent, account: &str, token: &str, a: &Attachment) -> Result<String, String> {
    let bytes = std::fs::read(&a.path).map_err(|e| format!("could not open the file: {e}"))?;
    if media::is_text_like(&a.name, &a.mime) {
        return Ok(cap(&String::from_utf8_lossy(&bytes)));
    }
    let (ct, body) = media::multipart(&[("files", &a.name, &a.mime, &bytes)]);
    let url = format!("{}/accounts/{account}/ai/tomarkdown", base());
    let resp = agent
        .post(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .header("Content-Type", &ct)
        .send(&body[..])
        .map_err(|e| format!("Could not reach Cloudflare: {e}"))?;
    let v = parse_response(resp)?;
    let item = &v["result"][0];
    if item["format"] == "error" {
        return Err(item["error"].as_str().unwrap_or("the file could not be converted").to_owned());
    }
    let text = item["data"].as_str().unwrap_or("").trim();
    if text.is_empty() {
        Err("no readable text was found in the file".into())
    } else {
        Ok(cap(text))
    }
}

// ---------------------------------------------------------------------------------------------
// Generating media
// ---------------------------------------------------------------------------------------------

pub enum Job {
    Image(String),
    /// (instruction, path of the picture to edit)
    Edit(String, String),
}

impl Job {
    pub fn kind(&self) -> &'static str {
        match self {
            Job::Image(_) | Job::Edit(..) => "image",
        }
    }
}

pub fn spawn_job(ctx: eframe::egui::Context, chat_id: u64, msg_id: u64, job: Job, tx: Sender<(u64, Event)>) {
    std::thread::spawn(move || {
        let kind = job.kind().to_owned();
        let ev = match make_media(&job) {
            Ok(att) => Event::Media { msg_id, att },
            Err(error) => Event::MediaError { msg_id, kind, error },
        };
        let _ = tx.send((chat_id, ev));
        ctx.request_repaint();
    });
}

fn make_media(job: &Job) -> Result<Attachment, String> {
    let (account, token) = creds()?;
    match job {
        Job::Image(prompt) => {
            let agent = http(180);
            let body = json!({"prompt": prompt.chars().take(2000).collect::<String>(), "steps": 6});
            let v = post_json(&agent, &endpoint(&account, IMAGE_MODEL), &token, body)?;
            let b64 = v["result"]["image"].as_str().or_else(|| v["image"].as_str()).ok_or("no picture came back")?;
            let path = save_output(&agent, b64, "jpg")?;
            Ok(attachment("image", &path, prompt, ""))
        }
        Job::Edit(prompt, src) => {
            let agent = http(240);
            let bytes = media::prepare_image(src, 1536)?;
            let raw = media::b64_bytes(&bytes);
            let mk = |image: &str| {
                json!({"model": EDIT_MODEL, "input": {"prompt": prompt, "input_image": image, "output_format": "jpeg"}})
            };
            let mut r = post_json(&agent, &unified_endpoint(&account), &token, mk(&raw));
            if r.is_err() {
                if let Ok(v) = post_json(&agent, &unified_endpoint(&account), &token, mk(&media::jpeg_data_url(&bytes))) {
                    r = Ok(v);
                }
            }
            let v = r?;
            check_state(&v)?;
            let out = v["result"]["image"].as_str().or_else(|| v["result"]["output"].as_str()).ok_or("no picture came back")?;
            let path = save_output(&agent, out, "jpg")?;
            Ok(attachment("image", &path, &format!("edit: {prompt}"), ""))
        }
    }
}

fn check_state(v: &Value) -> Result<(), String> {
    match v["state"].as_str() {
        None | Some("Completed") | Some("completed") => Ok(()),
        Some(other) => Err(format!("the job did not finish (state: {other})")),
    }
}

fn attachment(kind: &str, path: &std::path::Path, prompt: &str, thumb: &str) -> Attachment {
    let p = path.to_string_lossy().to_string();
    Attachment {
        kind: kind.into(),
        name: format!("{kind}.{}", media::ext(&p)),
        mime: media::mime_for(&p).into(),
        thumb: thumb.into(),
        generated: true,
        desc: prompt.into(),
        path: p,
    }
}

/// `data` is an http(s) URL, a data URL or raw base64. Save it into the media folder.
fn save_output(agent: &ureq::Agent, data: &str, default_ext: &str) -> Result<PathBuf, String> {
    let bytes: Vec<u8> = if data.starts_with("http://") || data.starts_with("https://") {
        let resp = agent.get(data).call().map_err(|e| format!("Could not download the result: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Could not download the result ({})", resp.status().as_u16()));
        }
        let mut buf = Vec::new();
        resp.into_body().into_reader().read_to_end(&mut buf).map_err(|e| format!("Download failed: {e}"))?;
        buf
    } else {
        media::decode_b64(data).ok_or("the picture came back in an unknown format")?
    };
    if bytes.len() < 64 {
        return Err("the result was empty".into());
    }
    let path = media::new_path(&media::sniff_ext(&bytes, default_ext));
    std::fs::write(&path, &bytes).map_err(|e| format!("Could not save the result: {e}"))?;
    Ok(path)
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
    let resp = http(30)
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
    static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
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
        let req = Request { model: MODELS[0].0.into(), history: vec![Turn { user: true, text: "hi".into(), atts: vec![] }], system_extra: String::new() };
        let send = |e: Event| tx.send(e).unwrap();
        run(&req, &AtomicBool::new(false), &send).unwrap();
        let text: String = rx.try_iter().filter_map(|e| if let Event::Token(t) = e { Some(t) } else { None }).collect();
        assert_eq!(text, "Hello");
    }

    /// Fake Cloudflare that answers by URL path and records what it was sent.
    fn fake_server(seen: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut s = conn.unwrap();
                let seen = seen.clone();
                std::thread::spawn(move || {
                    let mut data = Vec::new();
                    let mut buf = [0u8; 65536];
                    loop {
                        let n = s.read(&mut buf).unwrap_or(0);
                        data.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&data).to_string();
                        if let Some(h) = text.find("\r\n\r\n") {
                            let len = text[..h].to_lowercase().split("content-length:").nth(1).and_then(|x| x.lines().next()).and_then(|x| x.trim().parse::<usize>().ok()).unwrap_or(0);
                            if data.len() >= h + 4 + len || n == 0 {
                                break;
                            }
                        } else if n == 0 {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&data).to_string();
                    let path = text.split_whitespace().nth(1).unwrap_or("").to_owned();
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
                    seen.lock().unwrap().push((path.clone(), body));
                    let (ctype, out) = if path.contains("vision") {
                        ("application/json", r#"{"success":true,"result":{"response":"A red apple on a table"}}"#.to_string())
                    } else if path.contains("flux-1-schnell") {
                        let img = media::b64_bytes(&media::prepare_image(&std::env::var("TEST_PNG").unwrap(), 64).unwrap());
                        ("application/json", format!(r#"{{"success":true,"result":{{"image":"{img}"}}}}"#))
                    } else {
                        ("text/event-stream", "data: {\"response\":\"It is an apple.\"}\n\ndata: [DONE]\n\n".to_string())
                    };
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
                });
            }
        });
        port
    }

    #[test]
    fn reads_attached_image_and_generates_images() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mysion_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30])).save(&png).unwrap();
        std::env::set_var("TEST_PNG", &png);
        crate::store::set_dir(dir.clone());

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let port = fake_server(seen.clone());
        std::env::set_var("MYSION_API_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("CLOUDFLARE_ACCOUNT_ID", "acc");
        std::env::set_var("CLOUDFLARE_API_TOKEN", "tok");

        // 1. a chat turn with an attached picture: vision first, then the text model sees the description
        let att = Attachment { kind: "image".into(), path: png.to_string_lossy().into(), name: "a.png".into(), mime: "image/png".into(), ..Default::default() };
        let req = Request {
            model: MODELS[0].0.into(),
            history: vec![Turn { user: true, text: "what is this?".into(), atts: vec![att] }],
            system_extra: "memories here".into(),
        };
        let (tx, rx) = channel();
        let send = |e: Event| tx.send(e).unwrap();
        run(&req, &AtomicBool::new(false), &send).unwrap();
        let evs: Vec<Event> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Event::Described { desc, .. } if desc.contains("red apple"))));
        let text: String = evs.iter().filter_map(|e| if let Event::Token(t) = e { Some(t.clone()) } else { None }).collect();
        assert_eq!(text, "It is an apple.");
        {
            let seen = seen.lock().unwrap();
            let vision = seen.iter().find(|(p, _)| p.contains("vision")).expect("vision call");
            assert!(vision.1.contains("data:image/jpeg;base64,"));
            let chat = seen.iter().find(|(p, _)| p.contains("llama-3.3")).expect("chat call");
            assert!(chat.1.contains("A red apple on a table") && chat.1.contains("memories here") && chat.1.contains("[[image:"));
        }

        // 2. image generation saves a file and returns a generated attachment
        let att = make_media(&Job::Image("a cat".into())).unwrap();
        assert!(att.generated && att.kind == "image" && std::path::Path::new(&att.path).exists());
        assert_eq!(att.desc, "a cat");
    }
}
#[cfg(test)]
mod paid_tests {
    use super::*;
    #[test]
    fn default_model_is_free() {
        assert!(!is_paid(default_model()));
        assert!(is_paid(MODELS[0].0));
    }
}
