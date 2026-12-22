#![allow(deprecated)]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{channel, Receiver, Sender},
    Arc,
};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, vec2, Align, Align2, Area, Button, CentralPanel, Color32, CornerRadius, Frame, Id, Layout, Margin, Order,
    Panel, pos2, Rect, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, Ui,
};

use crate::{
    agent::{self, Action},
    auth,
    api::{self, Event, Job, Turn, MODELS},
    ime, markdown, media, platform,
    store::{self, Account, Attachment, Chat, Data, Msg, IMAGE_LIMIT, MEMORY_LIMIT, MONTHLY_LIMIT, VIDEO_LIMIT},
    theme::{self, Colors},
};

const WIDE: f32 = 820.0;
const COLUMN: f32 = 760.0;
/// Extra room above the top bar on Android, where the app is full screen (camera cut-outs).
const TOP_INSET: i8 = if cfg!(target_os = "android") { 18 } else { 8 };
const MAX_STAGED: usize = 6;
const SUGGESTIONS: &[(&str, &str)] = &[
    ("Explain the borrow checker", "Explain how Rust's borrow checker works, with a simple example"),
    ("Plan my week", "Help me plan a focused 5-day workweek for shipping a side project"),
    ("Write an announcement", "Write a short, punchy product announcement for a new AI app called Mysion"),
    ("Surprise me", "Give me three surprising, true facts about deep-sea creatures"),
];

struct Streaming {
    chat_id: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Login,
    Chat,
}

/// What the next message will do.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Chat,
    Image,
    Video,
}

pub struct MysionApp {
    data: Data,
    account: Account,
    screen: Screen,
    current: Option<u64>,
    input: String,
    search: String,
    drawer: bool,
    settings_open: bool,
    memory_open: bool,
    plus_open: bool,
    plus_rect: Rect,
    composer_top: f32,
    mode: Mode,
    staged: Vec<Attachment>,
    draft: store::Settings,
    streaming: Option<Streaming>,
    tx: Sender<(u64, Event)>,
    rx: Receiver<(u64, Event)>,
    applied_light: Option<bool>,
    scroll_to_bottom: bool,
    /// Chat whose newest reply is being typed out, and how many characters are visible so far.
    reveal_chat: Option<u64>,
    shown: f32,
    ime: ime::Bridge,
    ime_email: ime::Bridge,
    ime_pass: ime::Bridge,
    form_email: String,
    form_pass: String,
    form_signup: bool,
    /// Keyboard height in points (smoothed) and whether it was open last frame.
    ime_h: f32,
    ime_open: bool,
    /// Keep polling for results from the Android side (file picker, Google sign-in) until then.
    poll_until: Option<Instant>,
    last_poll: Instant,
    signing_in: bool,
    login_error: String,
    toast: Option<(String, Instant)>,
    /// The current reply already used its one memory lookup.
    recall_used: bool,
}

impl MysionApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = Self {
            data: Data::default(),
            account: Account::default(),
            screen: Screen::Login,
            current: None,
            input: String::new(),
            search: String::new(),
            drawer: false,
            settings_open: false,
            memory_open: false,
            plus_open: false,
            plus_rect: Rect::NOTHING,
            composer_top: 0.0,
            mode: Mode::Chat,
            staged: Vec::new(),
            draft: store::Settings::default(),
            streaming: None,
            tx,
            rx,
            applied_light: None,
            scroll_to_bottom: true,
            reveal_chat: None,
            shown: 0.0,
            ime: ime::Bridge::default(),
            ime_email: ime::Bridge::default(),
            ime_pass: ime::Bridge::default(),
            form_email: String::new(),
            form_pass: String::new(),
            form_signup: false,
            ime_h: 0.0,
            ime_open: false,
            poll_until: None,
            last_poll: Instant::now(),
            signing_in: false,
            login_error: String::new(),
            toast: None,
            recall_used: false,
        };
        // Already signed in (or chose guest) on a previous launch: go straight to the chat.
        if let Some(acc) = store::load_account() {
            app.enter(acc);
        }
        app
    }

    /// Load this account's data and open the chat screen.
    fn enter(&mut self, account: Account) {
        store::save_account(&account);
        store::set_user(&account.key());
        self.account = account;
        let mut data = store::load();
        if !MODELS.iter().any(|m| m.0 == data.settings.model) {
            data.settings.model = MODELS[0].0.to_owned();
        }
        // A reply that was cut off by closing the app has no text; drop the empty placeholder.
        for chat in &mut data.chats {
            if chat.messages.last().is_some_and(|m| !m.user && m.text.is_empty()) {
                chat.messages.pop();
            }
        }
        // Reopen the most recent chat so the conversation is there when the app starts.
        self.current = data.chats.iter().max_by_key(|c| c.updated).map(|c| c.id);
        self.draft = data.settings.clone();
        self.data = data;
        self.screen = Screen::Chat;
        self.signing_in = false;
        self.login_error.clear();
        self.scroll_to_bottom = true;
        self.applied_light = None;
    }

    fn sign_out(&mut self) {
        self.stop();
        self.persist();
        platform::sign_out();
        store::clear_account();
        store::set_user("");
        self.data = Data::default();
        self.account = Account::default();
        self.current = None;
        self.staged.clear();
        self.mode = Mode::Chat;
        self.settings_open = false;
        self.memory_open = false;
        self.drawer = false;
        self.screen = Screen::Login;
        self.applied_light = None;
    }

    fn colors(&self) -> Colors {
        theme::colors(self.data.settings.light)
    }

    fn chat_mut(&mut self, id: u64) -> Option<&mut Chat> {
        self.data.chats.iter_mut().find(|c| c.id == id)
    }

    fn current_chat(&self) -> Option<&Chat> {
        let id = self.current?;
        self.data.chats.iter().find(|c| c.id == id)
    }

    fn persist(&self) {
        if self.screen == Screen::Chat {
            store::save(&self.data);
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    fn new_chat(&mut self) {
        self.stop();
        self.current = None;
        self.drawer = false;
        self.staged.clear();
        self.mode = Mode::Chat;
    }

    fn stop(&mut self) {
        self.reveal_chat = None;
        if let Some(s) = self.streaming.take() {
            s.cancel.store(true, Ordering::Relaxed);
            // Drop the empty placeholder if nothing streamed in.
            if let Some(chat) = self.chat_mut(s.chat_id) {
                if chat.messages.last().is_some_and(|m| !m.user && m.text.is_empty() && m.pending.is_none()) {
                    chat.messages.pop();
                }
            }
            self.persist();
        }
    }

    /// The chat to send into; a new one (titled from `text`) when none is open.
    fn ensure_chat(&mut self, text: &str) -> u64 {
        if let Some(id) = self.current {
            return id;
        }
        let id = store::now() * 1000 + (self.data.chats.len() as u64 % 1000);
        let title: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
        let title = if title.is_empty() { "New chat".to_owned() } else { title };
        self.data.chats.insert(0, Chat { id, title, messages: vec![], updated: store::now(), titled: false });
        self.current = Some(id);
        id
    }

    /// Newest picture in a chat (attached or generated) - what "edit it" refers to.
    fn latest_image(&self, chat_id: u64) -> Option<String> {
        let chat = self.data.chats.iter().find(|c| c.id == chat_id)?;
        chat.messages.iter().rev().flat_map(|m| m.atts.iter().rev()).find(|a| a.kind == "image").map(|a| a.path.clone())
    }

    fn send(&mut self, ctx: &egui::Context, text: &str) {
        self.send_with(ctx, text, Vec::new());
    }

    fn send_with(&mut self, ctx: &egui::Context, text: &str, atts: Vec<Attachment>) {
        let text = text.trim();
        if (text.is_empty() && atts.is_empty()) || self.streaming.is_some() {
            return;
        }
        match self.mode {
            Mode::Chat => {}
            Mode::Image | Mode::Video => {
                if !text.is_empty() {
                    let mode = self.mode;
                    self.send_direct(ctx, text, atts, mode);
                }
                return;
            }
        }
        if self.data.limit_reached() {
            return;
        }
        let id = self.ensure_chat(text);
        if let Some(chat) = self.chat_mut(id) {
            let mut m = Msg::new(true, text);
            m.atts = atts;
            chat.messages.push(m);
            chat.updated = store::now();
            chat.messages.push(Msg::new(false, ""));
        }
        self.data.count_message();
        self.recall_used = false;
        self.persist();
        self.start_stream(ctx, id, String::new());
    }

    /// Ask the model to answer the chat's last user message (the last message is the empty reply slot).
    fn start_stream(&mut self, ctx: &egui::Context, id: u64, extra: String) {
        let memories = &self.data.memories;
        let (history, user_text) = {
            let Some(chat) = self.data.chats.iter().find(|c| c.id == id) else { return };
            let n = chat.messages.len().saturating_sub(1);
            let history: Vec<Turn> = chat.messages[..n]
                .iter()
                .map(|m| Turn { user: m.user, text: m.text.clone(), atts: m.atts.clone() })
                .collect();
            let user_text = chat.messages[..n].iter().rev().find(|m| m.user).map(|m| m.text.clone()).unwrap_or_default();
            (history, user_text)
        };
        let system_extra = format!("{}\n{extra}", agent::context(memories, &user_text));
        self.reveal_chat = Some(id);
        self.shown = 0.0;
        let cancel = Arc::new(AtomicBool::new(false));
        self.streaming = Some(Streaming { chat_id: id, cancel: cancel.clone() });
        self.scroll_to_bottom = true;
        let request = api::Request { model: self.data.settings.model.clone(), history, system_extra };
        api::spawn(ctx.clone(), id, request, cancel, self.tx.clone());
        ctx.request_repaint();
    }

    /// "Create image" / "Create video" mode: the text goes straight to the generator.
    fn send_direct(&mut self, ctx: &egui::Context, text: &str, atts: Vec<Attachment>, mode: Mode) {
        let id = self.ensure_chat(text);
        let src = atts.iter().find(|a| a.kind == "image").map(|a| a.path.clone());
        let (job, kind) = match (mode, src) {
            (Mode::Video, _) => (Job::Video(text.to_owned()), "video"),
            (_, Some(src)) => (Job::Edit(text.to_owned(), src), "edit"),
            _ => (Job::Image(text.to_owned()), "image"),
        };
        let allowed = if job.kind() == "video" { self.data.videos_left() > 0 } else { self.data.images_left() > 0 };
        let msg_id = {
            let Some(chat) = self.chat_mut(id) else { return };
            let mut m = Msg::new(true, text);
            m.atts = atts;
            chat.messages.push(m);
            let mut reply = Msg::new(false, "");
            if allowed {
                reply.pending = Some(kind.to_owned());
            } else if job.kind() == "video" {
                reply.text = format!("You've used all {VIDEO_LIMIT} video generations for this month.");
            } else {
                reply.text = format!("You've used all {IMAGE_LIMIT} image generations for this month.");
            }
            let rid = reply.id;
            chat.messages.push(reply);
            chat.updated = store::now();
            rid
        };
        if allowed {
            if job.kind() == "video" {
                self.data.count_video();
            } else {
                self.data.count_image();
            }
            api::spawn_job(ctx.clone(), id, msg_id, job, self.tx.clone());
        }
        self.mode = Mode::Chat;
        self.scroll_to_bottom = true;
        self.persist();
        ctx.request_repaint();
    }

    fn regenerate(&mut self, ctx: &egui::Context) {
        if self.streaming.is_some() {
            return;
        }
        let Some(id) = self.current else { return };
        let Some(chat) = self.chat_mut(id) else { return };
        while chat.messages.last().is_some_and(|m| !m.user) {
            chat.messages.pop();
        }
        if let Some(last) = chat.messages.pop() {
            let prev = self.mode;
            self.mode = Mode::Chat;
            self.send_with(ctx, &last.text, last.atts);
            self.mode = prev;
        }
    }

    /// The reply is complete: run the actions the model asked for and clean the text.
    fn finish_reply(&mut self, ctx: &egui::Context, id: u64) {
        let raw = self.chat_mut(id).and_then(|c| c.messages.last()).map(|m| m.text.clone()).unwrap_or_default();
        let (clean, actions) = agent::parse(&raw);
        let mut recall: Option<String> = None;
        let mut jobs: Vec<Job> = Vec::new();
        let (mut remembered, mut forgot) = (false, false);
        let mut notes: Vec<String> = Vec::new();
        for a in actions {
            match a {
                Action::Remember(t) => {
                    remembered |= agent::remember(&mut self.data.memories, &t, store::new_id(), store::now());
                }
                Action::Forget(w) => forgot |= agent::forget(&mut self.data.memories, &w) > 0,
                Action::Recall(q) => recall = Some(q),
                Action::Image(p) => jobs.push(Job::Image(p)),
                Action::Edit(p) => match self.latest_image(id) {
                    Some(src) => jobs.push(Job::Edit(p, src)),
                    None => notes.push("I couldn't find a picture to edit. Attach one with the + button.".into()),
                },
                Action::Video(p) => jobs.push(Job::Video(p)),
            }
        }

        // One memory lookup per reply: answer again with the results in view.
        if let (Some(q), false, true) = (&recall, self.recall_used, jobs.is_empty()) {
            self.recall_used = true;
            let found = agent::search(&self.data.memories, q, 8);
            let list = if found.is_empty() {
                "none".to_owned()
            } else {
                found.iter().map(|m| format!("- {}", m.text)).collect::<Vec<_>>().join("\n")
            };
            let extra = format!("Memory lookup for \"{q}\" returned:\n{list}\nAnswer the user now using this.");
            if let Some(m) = self.chat_mut(id).and_then(|c| c.messages.last_mut()) {
                m.text.clear();
            }
            self.persist();
            self.start_stream(ctx, id, extra);
            return;
        }
        self.recall_used = false;
        if remembered {
            self.toast("Saved to memory");
        }

        let mut text = clean;
        let mut started: Vec<(u64, Job)> = Vec::new();
        let msg_id = self.chat_mut(id).and_then(|c| c.messages.last()).map(|m| m.id).unwrap_or(0);
        for job in jobs {
            let video = job.kind() == "video";
            let left = if video { self.data.videos_left() } else { self.data.images_left() };
            if left == 0 {
                let (n, what) = if video { (VIDEO_LIMIT, "video") } else { (IMAGE_LIMIT, "image") };
                notes.push(format!("You've used all {n} {what} generations for this month."));
                continue;
            }
            if video {
                self.data.count_video();
            } else {
                self.data.count_image();
            }
            started.push((msg_id, job));
        }
        if text.is_empty() && started.is_empty() && notes.is_empty() {
            text = if remembered {
                "Got it, I'll remember that.".into()
            } else if forgot {
                "Done, I've forgotten that.".into()
            } else {
                "Done.".into()
            };
        }
        for n in notes {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&n);
        }
        let mut want_title = None;
        if let Some(c) = self.chat_mut(id) {
            c.updated = store::now();
            if let Some(m) = c.messages.last_mut() {
                m.text = text.clone();
                if let Some((_, j)) = started.first() {
                    m.pending = Some(if matches!(j, Job::Edit(..)) { "edit" } else { j.kind() }.to_owned());
                }
            }
            if !c.titled && c.messages.len() == 2 {
                c.titled = true;
                let user = c.messages[0].text.clone();
                want_title = Some((if user.is_empty() { "Attachment".into() } else { user }, text.clone()));
            }
        }
        self.persist();
        for (mid, job) in started {
            api::spawn_job(ctx.clone(), id, mid, job, self.tx.clone());
        }
        if let Some((user, answer)) = want_title {
            api::spawn_title(ctx.clone(), id, user, answer, self.tx.clone());
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok((id, ev)) = self.rx.try_recv() {
            match ev {
                Event::Title(t) => {
                    if let Some(c) = self.chat_mut(id) {
                        c.title = t;
                    }
                    self.persist();
                    continue;
                }
                Event::Described { path, desc } => {
                    if let Some(c) = self.chat_mut(id) {
                        for a in c.messages.iter_mut().flat_map(|m| m.atts.iter_mut()) {
                            if a.path == path {
                                a.desc = desc.clone();
                            }
                        }
                    }
                    self.persist();
                    continue;
                }
                Event::Media { msg_id, att } => {
                    if let Some(m) = self.chat_mut(id).and_then(|c| c.messages.iter_mut().find(|m| m.id == msg_id)) {
                        if m.text.trim().is_empty() {
                            m.text = if att.kind == "video" { "Here's your video." } else { "Here's your image." }.into();
                        }
                        m.pending = None;
                        m.atts.push(att);
                    }
                    self.scroll_to_bottom = true;
                    self.persist();
                    continue;
                }
                Event::MediaError { msg_id, kind, error } => {
                    self.data.refund(&kind);
                    if let Some(m) = self.chat_mut(id).and_then(|c| c.messages.iter_mut().find(|m| m.id == msg_id)) {
                        m.pending = None;
                        if !m.text.is_empty() {
                            m.text.push_str("\n\n");
                        }
                        m.text.push_str(&format!("I couldn't create the {kind}: {error}"));
                        m.error = m.atts.is_empty();
                    }
                    self.persist();
                    continue;
                }
                _ => {}
            }
            let active = self.streaming.as_ref().is_some_and(|s| s.chat_id == id);
            if !active {
                continue;
            }
            match ev {
                Event::Token(t) => {
                    if let Some(m) = self.chat_mut(id).and_then(|c| c.messages.last_mut()) {
                        m.text.push_str(&t);
                    }
                }
                Event::Done => {
                    self.streaming = None;
                    self.finish_reply(ctx, id);
                }
                Event::Error(e) => {
                    self.streaming = None;
                    self.reveal_chat = None;
                    if let Some(m) = self.chat_mut(id).and_then(|c| c.messages.last_mut()) {
                        if m.text.is_empty() {
                            m.text = e;
                            m.error = true;
                        }
                    }
                    self.persist();
                }
                _ => {}
            }
        }
    }

    /// Results from the Android side: picked files and the Google sign-in outcome.
    fn poll_platform(&mut self, ctx: &egui::Context) {
        let waiting = self.poll_until.is_some_and(|t| Instant::now() < t);
        if !waiting {
            self.poll_until = None;
            return;
        }
        if self.last_poll.elapsed() < Duration::from_millis(250) {
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        self.last_poll = Instant::now();
        ctx.request_repaint_after(Duration::from_millis(250));

        if self.signing_in {
            if let Some(acc) = store::load_account() {
                self.enter(acc);
                self.poll_until = None;
                return;
            }
            if let Some(e) = platform::take_signin_error() {
                self.signing_in = false;
                self.login_error = e;
                self.poll_until = None;
            }
        }
        if self.screen == Screen::Chat {
            let picked = platform::take_inbox();
            if !picked.is_empty() {
                self.poll_until = None;
            }
            for p in picked {
                self.stage(Attachment {
                    kind: if p.kind.is_empty() { media::kind_of(&p.name, &p.mime).into() } else { p.kind },
                    mime: if p.mime.is_empty() { media::mime_for(&p.name).into() } else { p.mime },
                    path: p.path,
                    name: p.name,
                    thumb: p.thumb,
                    ..Default::default()
                });
            }
        }
    }

    fn stage(&mut self, a: Attachment) {
        if self.staged.len() >= MAX_STAGED {
            self.toast(format!("You can attach up to {MAX_STAGED} files at once"));
            return;
        }
        self.staged.push(a);
    }

    /// Desktop: files dropped onto the window are attached (copied into the media folder).
    fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            let src = f.path().to_path_buf();
            let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_owned();
            let dest = media::media_dir().join(format!("att_{}_{}", store::new_id(), name));
            if std::fs::copy(&src, &dest).is_ok() {
                let path = dest.to_string_lossy().to_string();
                self.stage(Attachment {
                    kind: media::kind_of(&name, "").into(),
                    mime: media::mime_for(&name).into(),
                    path,
                    name,
                    ..Default::default()
                });
            }
        }
    }
}

impl eframe::App for MysionApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        self.poll_platform(ctx);
        if self.screen == Screen::Chat {
            self.take_dropped(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.applied_light != Some(self.data.settings.light) {
            theme::apply(&ctx, self.data.settings.light);
            self.applied_light = Some(self.data.settings.light);
        }
        let c = self.colors();

        // Keyboard: lift the composer above it (smoothly).
        let target = platform::ime_height_px() / ctx.pixels_per_point();
        self.ime_h = ctx.animate_value_with_time(Id::new("ime_h"), target, 0.12);

        if self.screen == Screen::Login {
            CentralPanel::default().frame(Frame::new().fill(c.bg)).show(ui, |ui| self.login_screen(ui, &c));
            return;
        }

        let wide = ui.available_width() >= WIDE;
        let open = target > 1.0;
        if open != self.ime_open {
            self.ime_open = open;
            self.scroll_to_bottom = true;
        }

        if wide {
            Panel::left("sidebar")
                .exact_size(280.0)
                .resizable(false)
                .frame(Frame::new().fill(c.side).inner_margin(Margin::same(12)))
                .show(ui, |ui| self.sidebar(ui, &c));
        }

        Panel::top("topbar")
            .frame(Frame::new().fill(c.bg).inner_margin(Margin { left: 12, right: 12, top: TOP_INSET, bottom: 8 }))
            .show_separator_line(false)
            .show(ui, |ui| self.topbar(ui, &c, wide));

        let composer = Panel::bottom("composer")
            .frame(Frame::new().fill(c.bg).inner_margin(Margin { left: 12, right: 12, top: 4, bottom: 10 }))
            .show_separator_line(false)
            .show(ui, |ui| {
                self.composer(ui, &c);
                ui.add_space(self.ime_h);
            });
        self.composer_top = composer.response.rect.top();

        CentralPanel::default()
            .frame(Frame::new().fill(c.bg))
            .show(ui, |ui| self.conversation(ui, &c));

        // Background threads can't always wake the Android event loop, so poll while a reply is
        // streaming or being typed out; otherwise the screen only updates on the next touch.
        let generating = self.current_chat().is_some_and(|ch| ch.messages.iter().any(|m| m.pending.is_some()));
        if self.streaming.is_some() || self.reveal_chat.is_some() || generating {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        if !wide && self.drawer {
            self.drawer_overlay(&ctx, &c);
        }
        if self.plus_open {
            self.plus_menu(&ctx, &c);
        }
        if self.settings_open {
            self.settings_window(&ctx, &c);
        }
        if self.memory_open {
            self.memory_window(&ctx, &c);
        }
        self.toast_view(&ctx, &c);
    }
}

// ---------------------------------------------------------------------------------------------
// Pieces
// ---------------------------------------------------------------------------------------------

fn logo(ui: &mut Ui, size: f32, c: &Colors) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let p = ui.painter();
    p.circle_stroke(rect.center(), size * 0.40, Stroke::new(size * 0.11, c.accent));
    p.circle_filled(rect.center(), size * 0.16, c.accent);
}

#[derive(Clone, Copy)]
enum Icon {
    Menu,
    Compose,
    Copy,
    Redo,
}

fn icon_button(ui: &mut Ui, icon: Icon, c: &Colors) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::click());
    let color = if resp.hovered() { c.strong } else { c.muted };
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(10), c.surface2);
    }
    let p = ui.painter();
    let m = rect.center();
    let s = Stroke::new(1.8, color);
    match icon {
        Icon::Menu => {
            for dy in [-6.0, 0.0, 6.0] {
                p.line_segment([m + vec2(-8.0, dy), m + vec2(8.0, dy)], s);
            }
        }
        Icon::Compose => {
            p.rect_stroke(Rect::from_center_size(m + vec2(-1.0, 1.0), vec2(15.0, 15.0)), CornerRadius::same(3), s, egui::StrokeKind::Inside);
            p.line_segment([m + vec2(-2.0, 2.0), m + vec2(8.0, -8.0)], Stroke::new(2.6, color));
        }
        Icon::Copy => {
            p.rect_stroke(Rect::from_center_size(m + vec2(2.0, 2.0), vec2(12.0, 12.0)), CornerRadius::same(2), s, egui::StrokeKind::Inside);
            p.rect_stroke(Rect::from_center_size(m + vec2(-2.0, -2.0), vec2(12.0, 12.0)), CornerRadius::same(2), s, egui::StrokeKind::Inside);
        }
        Icon::Redo => {
            let pts: Vec<_> = (0..=14)
                .map(|i| {
                    let a = (i as f32 / 14.0) * std::f32::consts::PI * 1.6 - 0.6;
                    m + vec2(a.cos(), a.sin()) * 8.0
                })
                .collect();
            let end = *pts.last().unwrap();
            p.add(Shape::line(pts, s));
            p.line_segment([end, end + vec2(-1.0, -6.0)], s);
            p.line_segment([end, end + vec2(6.0, 0.0)], s);
        }
    }
    resp
}

/// Three bouncing dots and a softly pulsing label while the reply hasn't started yet.
fn thinking(ui: &mut Ui, c: &Colors) {
    let t = ui.input(|i| i.time) as f32;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(36.0, 24.0), Sense::hover());
        for k in 0..3 {
            let wave = ((t * 4.0) - k as f32 * 0.7).sin() * 0.5 + 0.5;
            let center = pos2(rect.left() + 6.0 + k as f32 * 12.0, rect.center().y - 4.0 * wave);
            ui.painter().circle_filled(center, 3.0 + 2.0 * wave, c.accent.gamma_multiply(0.35 + 0.65 * wave));
        }
        let glow = ((t * 2.2).sin() * 0.5 + 0.5) * 0.6 + 0.4;
        ui.label(RichText::new("Thinking").italics().color(c.muted.gamma_multiply(glow)));
    });
    ui.ctx().request_repaint();
}

impl MysionApp {
    fn topbar(&mut self, ui: &mut Ui, c: &Colors, wide: bool) {
        ui.horizontal(|ui| {
            if !wide && icon_button(ui, Icon::Menu, c).clicked() {
                self.drawer = true;
            }
            let model = api::model_name(&self.data.settings.model);
            ui.menu_button(RichText::new(model).strong().color(c.strong), |ui| {
                for (id, name, desc) in MODELS {
                    let selected = self.data.settings.model == *id;
                    let label = format!("{name}  ·  {desc}");
                    if ui.selectable_label(selected, label).clicked() {
                        self.data.settings.model = (*id).to_owned();
                        self.persist();
                        ui.close();
                    }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Icon::Compose, c).on_hover_text("New chat").clicked() {
                    self.new_chat();
                }
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui, c: &Colors) {
        ui.horizontal(|ui| {
            logo(ui, 26.0, c);
            ui.label(RichText::new("Mysion").size(19.0).strong().color(c.strong));
        });
        ui.add_space(6.0);

        let new = Button::new(RichText::new("+  New chat").color(c.strong))
            .fill(c.surface)
            .stroke(Stroke::new(1.0, c.border))
            .min_size(vec2(ui.available_width(), 42.0));
        if ui.add(new).clicked() {
            self.new_chat();
        }

        ui.add(
            TextEdit::singleline(&mut self.search)
                .hint_text("Search chats")
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(12, 9)),
        );

        let q = self.search.trim().to_lowercase();
        let now = store::now();
        let mut rows: Vec<(u64, String, u64)> = self
            .data
            .chats
            .iter()
            .filter(|c| q.is_empty() || c.title.to_lowercase().contains(&q))
            .map(|c| (c.id, c.title.clone(), c.updated))
            .collect();
        rows.sort_by(|a, b| b.2.cmp(&a.2));

        let footer_h = 52.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        let mut open: Option<u64> = None;
        let mut delete: Option<u64> = None;
        ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            if rows.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(if q.is_empty() { "Your chats will appear here" } else { "No matches" }).color(c.muted));
            }
            let mut last_group = "";
            for (id, title, updated) in &rows {
                let age = now.saturating_sub(*updated);
                let group = if age < 86_400 { "Today" } else if age < 7 * 86_400 { "Previous 7 days" } else { "Older" };
                if group != last_group {
                    ui.add_space(8.0);
                    ui.label(RichText::new(group.to_uppercase()).size(11.5).color(c.muted));
                    last_group = group;
                }
                let selected = self.current == Some(*id);
                ui.horizontal(|ui| {
                    let w = ui.available_width() - 40.0;
                    let r = ui.add_sized([w, 36.0], Button::selectable(selected, title).truncate());
                    if r.clicked() {
                        open = Some(*id);
                    }
                    if ui.add(Button::new(RichText::new("×").size(18.0).color(c.muted)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE).min_size(vec2(30.0, 36.0))).clicked() {
                        delete = Some(*id);
                    }
                });
            }
        });
        if let Some(id) = open {
            self.stop();
            self.current = Some(id);
            self.drawer = false;
            self.scroll_to_bottom = true;
        }
        if let Some(id) = delete {
            if self.current == Some(id) {
                self.stop();
                self.current = None;
            }
            self.data.chats.retain(|c| c.id != id);
            self.persist();
        }

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Memory").clicked() {
                self.memory_open = true;
                self.drawer = false;
            }
            if ui.button("Settings").clicked() {
                self.draft = self.data.settings.clone();
                self.settings_open = true;
                self.drawer = false;
            }
            let light = self.data.settings.light;
            if ui.button(if light { "Light" } else { "Dark" }).clicked() {
                self.data.settings.light = !light;
                self.persist();
            }
        });
    }

    fn drawer_overlay(&mut self, ctx: &egui::Context, c: &Colors) {
        let screen = ctx.content_rect();
        let mut close = false;
        Area::new(Id::unique("scrim")).order(Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(150));
            if resp.clicked() {
                close = true;
            }
        });
        let width = (screen.width() * 0.84).min(330.0);
        Area::new(Id::unique("drawer")).order(Order::Tooltip).fixed_pos(screen.min).show(ctx, |ui| {
            Frame::new().fill(c.side).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(width - 24.0);
                ui.set_min_height(screen.height() - 24.0);
                self.sidebar(ui, c);
            });
        });
        if close {
            self.drawer = false;
        }
    }

    fn conversation(&mut self, ui: &mut Ui, c: &Colors) {
        let empty = self.current_chat().is_none_or(|ch| ch.messages.is_empty());
        if empty {
            self.empty_state(ui, c);
            return;
        }
        let avail = ui.available_width();
        let col = avail.min(COLUMN) - 24.0;
        let x = ((avail - col) / 2.0).max(0.0);
        let streaming = self.streaming.is_some();
        let stick = std::mem::take(&mut self.scroll_to_bottom);
        let mut messages: Vec<Msg> = self.current_chat().map(|ch| ch.messages.clone()).unwrap_or_default();
        let last = messages.len().saturating_sub(1);
        let mut regenerate = false;
        let mut open: Option<(String, String)> = None;
        let mut save: Option<(String, String)> = None;

        // Hide action tags (and a half-written one) from the text.
        for m in messages.iter_mut().filter(|m| !m.user && !m.error) {
            m.text = agent::strip_for_display(&m.text);
        }

        // Typewriter: reveal the newest reply gradually, faster the further behind we are.
        let revealing = self.reveal_chat.is_some() && self.reveal_chat == self.current;
        if revealing {
            if let Some(m) = messages.last_mut().filter(|m| !m.user && !m.error) {
                let total = m.text.chars().count() as f32;
                let dt = ui.input(|i| i.stable_dt).min(0.1);
                let speed = (45.0 + (total - self.shown).max(0.0) * 2.5).min(600.0);
                self.shown = (self.shown + speed * dt).min(total);
                m.text = m.text.chars().take(self.shown as usize).collect();
                if self.shown >= total && !streaming {
                    self.reveal_chat = None; // fully typed out
                }
                ui.ctx().request_repaint();
            }
        }
        let typing = streaming || revealing;

        let mut area = ScrollArea::vertical()
            .id_salt(self.current.unwrap_or(0))
            .auto_shrink([false, false])
            .stick_to_bottom(true);
        if stick {
            area = area.vertical_scroll_offset(1.0e7);
        }
        area.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(x + 12.0);
                ui.vertical(|ui| {
                    ui.set_width(col);
                    ui.add_space(6.0);
                    for (i, m) in messages.iter().enumerate() {
                        if m.user {
                            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                Frame::new()
                                    .fill(c.surface2)
                                    .stroke(Stroke::new(1.0, c.border))
                                    .corner_radius(CornerRadius { nw: 20, ne: 20, sw: 20, se: 6 })
                                    .inner_margin(Margin::symmetric(14, 10))
                                    .show(ui, |ui| {
                                        ui.set_max_width(col * 0.82);
                                        ui.vertical(|ui| {
                                            for a in &m.atts {
                                                if attachment_view(ui, a, c, 220.0).clicked() && a.kind != "doc" {
                                                    open = Some((a.path.clone(), a.mime.clone()));
                                                }
                                                ui.add_space(6.0);
                                            }
                                            if !m.text.is_empty() {
                                                ui.add(egui::Label::new(RichText::new(&m.text).size(16.0).color(c.strong)).wrap());
                                            }
                                        });
                                    });
                            });
                        } else {
                            ui.horizontal_top(|ui| {
                                logo(ui, 26.0, c);
                                ui.vertical(|ui| {
                                    ui.set_width(col - 38.0);
                                    if m.text.is_empty() && typing && i == last && m.pending.is_none() {
                                        thinking(ui, c);
                                    } else if m.error {
                                        Frame::new()
                                            .stroke(Stroke::new(1.0, c.danger))
                                            .fill(c.danger.gamma_multiply(0.1))
                                            .corner_radius(CornerRadius::same(12))
                                            .inner_margin(Margin::symmetric(12, 9))
                                            .show(ui, |ui| ui.label(RichText::new(&m.text).color(c.danger)));
                                    } else if !m.text.is_empty() {
                                        markdown::render(ui, &m.text, c);
                                    }
                                    for a in &m.atts {
                                        ui.add_space(6.0);
                                        if attachment_view(ui, a, c, (col - 38.0).min(420.0)).clicked() {
                                            open = Some((a.path.clone(), a.mime.clone()));
                                        }
                                        if a.generated {
                                            ui.horizontal(|ui| {
                                                if ui.add(Button::new(RichText::new("Save to gallery").size(13.0).color(c.muted)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                                                    save = Some((a.path.clone(), a.mime.clone()));
                                                }
                                            });
                                        }
                                    }
                                    if let Some(kind) = &m.pending {
                                        ui.add_space(6.0);
                                        generating_box(ui, kind, c, (col - 38.0).min(420.0));
                                    }
                                    if i == last && !typing && !m.text.is_empty() && m.pending.is_none() {
                                        ui.horizontal(|ui| {
                                            #[cfg(not(target_os = "android"))]
                                            if icon_button(ui, Icon::Copy, c).on_hover_text("Copy").clicked() {
                                                ui.ctx().copy_text(m.text.clone());
                                            }
                                            if icon_button(ui, Icon::Redo, c).on_hover_text("Regenerate").clicked() {
                                                regenerate = true;
                                            }
                                        });
                                    }
                                });
                            });
                        }
                        ui.add_space(14.0);
                    }
                });
            });
        });
        if let Some((path, mime)) = open {
            platform::open_media(&path, &mime);
        }
        if let Some((path, mime)) = save {
            let ok = platform::save_to_gallery(&path, &mime);
            self.toast(if ok { "Saved to your gallery" } else { "Could not save to the gallery" });
        }
        if regenerate {
            let ctx = ui.ctx().clone();
            self.regenerate(&ctx);
        }
    }

    fn empty_state(&mut self, ui: &mut Ui, c: &Colors) {
        let mut pick: Option<&str> = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.16).max(24.0));
                let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                // soft glow behind the mark
                for (r, a) in [(44.0, 10u8), (34.0, 16), (26.0, 24)] {
                    ui.painter().circle_filled(rect.center(), r, c.accent.gamma_multiply(a as f32 / 255.0));
                }
                ui.painter().circle_stroke(rect.center(), 22.0, Stroke::new(6.0, c.accent));
                ui.painter().circle_filled(rect.center(), 9.0, c.accent);
                ui.add_space(14.0);
                let hour = (store::now() / 3600 + 8) % 24; // good enough without a tz database
                let greeting = match hour { 0..=4 => "Burning the midnight oil", 5..=11 => "Good morning", 12..=17 => "Good afternoon", _ => "Good evening" };
                ui.label(RichText::new(greeting).size(34.0).color(c.strong));
                ui.label(RichText::new("What do you want to explore today?").size(16.5).color(c.muted));
                ui.add_space(18.0);
                for (label, prompt) in SUGGESTIONS {
                    let b = Button::new(RichText::new(*label).color(c.text))
                        .fill(c.surface)
                        .stroke(Stroke::new(1.0, c.border))
                        .corner_radius(CornerRadius::same(22))
                        .min_size(vec2(260.0, 44.0));
                    if ui.add(b).clicked() {
                        pick = Some(prompt);
                    }
                }
            });
        });
        if let Some(p) = pick {
            let ctx = ui.ctx().clone();
            self.send(&ctx, p);
        }
    }

    fn composer(&mut self, ui: &mut Ui, c: &Colors) {
        let ctx = ui.ctx().clone();
        let avail = ui.available_width();
        let width = avail.min(COLUMN);
        let busy = self.streaming.is_some();
        let input_id = Id::unique("chat_input");
        let mut submit = false;
        let limit_hit = self.data.limit_reached();
        let focused = ui.memory(|m| m.has_focus(input_id));
        self.ime.sync(&mut self.input, focused, ime::Kind::Chat);

        // Desktop: Enter sends, Shift+Enter inserts a newline. On touch devices Enter is a newline.
        #[cfg(not(target_os = "android"))]
        if ui.memory(|m| m.has_focus(input_id)) && !busy {
            let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if enter {
                submit = true;
            }
        }

        let mode = self.mode;
        let mut unstage: Option<usize> = None;
        let mut leave_mode = false;
        let mut toggle_plus = false;
        let mut stop = false;

        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            let left = MONTHLY_LIMIT.saturating_sub(self.data.used());
            if limit_hit {
                ui.label(RichText::new(format!("You've used all {MONTHLY_LIMIT} messages for this month. The limit resets next month.")).color(c.danger).size(13.5));
            } else if left <= 30 {
                ui.label(RichText::new(format!("{left} messages left this month")).color(c.muted).size(13.0));
            }
            Frame::new()
                .fill(c.surface)
                .stroke(Stroke::new(1.0, c.border))
                .corner_radius(CornerRadius::same(26))
                .inner_margin(Margin { left: 16, right: 10, top: 10, bottom: 8 })
                .show(ui, |ui| {
                    ui.set_width(width - 28.0);

                    if mode != Mode::Chat {
                        ui.horizontal(|ui| {
                            let (label, left) = if mode == Mode::Image {
                                ("Create image", self.data.images_left())
                            } else {
                                ("Create video", self.data.videos_left())
                            };
                            ui.label(RichText::new(format!("{label}  ·  {left} left this month")).size(13.5).color(c.accent));
                            if ui.add(Button::new(RichText::new("Cancel").size(13.0).color(c.muted)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                                leave_mode = true;
                            }
                        });
                    }

                    if !self.staged.is_empty() {
                        ScrollArea::horizontal().id_salt("staged").show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (i, a) in self.staged.iter().enumerate() {
                                    let r = attachment_view(ui, a, c, 64.0);
                                    let cr = Rect::from_center_size(r.rect.right_top() + vec2(-6.0, 6.0), vec2(22.0, 22.0));
                                    let hit = ui.interact(cr, Id::new(("unstage", i)), Sense::click());
                                    let p = ui.painter();
                                    p.circle_filled(cr.center(), 9.0, Color32::from_black_alpha(190));
                                    let s = Stroke::new(1.6, Color32::WHITE);
                                    let m = cr.center();
                                    p.line_segment([m + vec2(-3.5, -3.5), m + vec2(3.5, 3.5)], s);
                                    p.line_segment([m + vec2(-3.5, 3.5), m + vec2(3.5, -3.5)], s);
                                    if hit.clicked() {
                                        unstage = Some(i);
                                    }
                                    ui.add_space(4.0);
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }

                    let hint = match mode {
                        Mode::Chat => "Ask Mysion anything...",
                        Mode::Image if self.staged.iter().any(|a| a.kind == "image") => "How should I edit this picture?",
                        Mode::Image => "Describe the image you want...",
                        Mode::Video => "Describe the video you want...",
                    };
                    let edit = ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut self.input)
                                .id(input_id)
                                .hint_text(hint)
                                .desired_rows(1)
                                .desired_width(f32::INFINITY)
                                .frame(Frame::NONE)
                                .font(egui::TextStyle::Body),
                        )
                    });
                    // Text typed on the on-screen keyboard arrives outside egui's input events, so
                    // keep polling while the box has focus to show it right away.
                    if edit.inner.has_focus() {
                        ctx.request_repaint_after(Duration::from_millis(33));
                    }
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        // "+" on the left: attach files, create images / videos, memory.
                        let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
                        self.plus_rect = rect;
                        let p = ui.painter();
                        let active = self.plus_open || mode != Mode::Chat;
                        p.circle_stroke(rect.center(), 18.0, Stroke::new(1.2, if active { c.accent } else { c.border }));
                        if resp.hovered() || active {
                            p.circle_filled(rect.center(), 18.0, c.surface2);
                        }
                        let ink = if active { c.accent } else { c.strong };
                        let m = rect.center();
                        p.line_segment([m + vec2(-7.0, 0.0), m + vec2(7.0, 0.0)], Stroke::new(2.0, ink));
                        p.line_segment([m + vec2(0.0, -7.0), m + vec2(0.0, 7.0)], Stroke::new(2.0, ink));
                        if resp.clicked() {
                            toggle_plus = true;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let has_content = !self.input.trim().is_empty() || (mode == Mode::Chat && !self.staged.is_empty());
                            let enabled = busy || (has_content && (mode != Mode::Chat || !limit_hit));
                            let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
                            let fill = if busy { c.strong } else if enabled { c.accent } else { c.accent.gamma_multiply(0.3) };
                            let ink = if busy { c.bg } else { c.accent_ink };
                            let p = ui.painter();
                            p.circle_filled(rect.center(), 19.0, fill);
                            let m = rect.center();
                            if busy {
                                p.rect_filled(Rect::from_center_size(m, vec2(11.0, 11.0)), CornerRadius::same(2), ink);
                            } else {
                                let s = Stroke::new(2.4, ink);
                                p.add(Shape::line_segment([m + vec2(0.0, 7.0), m - vec2(0.0, 7.0)], s));
                                p.add(Shape::line(vec![m + vec2(-6.0, -1.0), m - vec2(0.0, 7.0), m + vec2(6.0, -1.0)], s));
                            }
                            if resp.clicked() {
                                if busy {
                                    stop = true;
                                } else if enabled {
                                    submit = true;
                                }
                            }
                            #[cfg(not(target_os = "android"))]
                            ui.label(RichText::new("Enter to send · Shift+Enter for new line").size(12.0).color(c.muted));
                        });
                    });
                });
        });

        if let Some(i) = unstage {
            self.staged.remove(i);
        }
        if leave_mode {
            self.mode = Mode::Chat;
        }
        if toggle_plus {
            self.plus_open = !self.plus_open;
        }
        if stop {
            self.stop();
        }
        if submit && !busy {
            let text = std::mem::take(&mut self.input);
            let atts = std::mem::take(&mut self.staged);
            self.send_with(&ctx, &text, atts);
            #[cfg(not(target_os = "android"))]
            ctx.memory_mut(|m| m.request_focus(input_id));
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context, c: &Colors) {
        let screen = ctx.content_rect();
        let w = (screen.width() - 32.0).clamp(280.0, 460.0);
        let mut open = true;
        let mut save = false;
        let mut wipe = false;
        let mut out = false;
        egui::Window::new(RichText::new("Settings").strong().size(18.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([w, 0.0])
            .frame(Frame::window(&ctx.global_style()).corner_radius(CornerRadius::same(20)).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                let who = if self.account.guest { "Guest".to_owned() } else { format!("{} ({})", self.account.display(), self.account.email) };
                ui.label(RichText::new(who).strong().color(c.strong));
                ui.add_space(4.0);
                ui.label(format!("Messages this month: {} / {}", self.data.used(), MONTHLY_LIMIT));
                ui.label(format!("Images: {} / {}    Videos: {} / {}", self.data.images_used(), IMAGE_LIMIT, self.data.videos_used(), VIDEO_LIMIT));
                ui.add_space(4.0);
                ui.label("Model");
                for (id, name, desc) in MODELS {
                    ui.radio_value(&mut self.draft.model, (*id).to_owned(), format!("{name} - {desc}"));
                }
                ui.add_space(6.0);
                ui.checkbox(&mut self.draft.light, "Light theme");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let b = Button::new(RichText::new("Save").strong().color(c.accent_ink)).fill(c.accent).min_size(vec2(96.0, 40.0));
                    if ui.add(b).clicked() {
                        save = true;
                    }
                    if ui.add(Button::new(RichText::new("Delete all chats").color(c.danger))).clicked() {
                        wipe = true;
                    }
                });
                ui.add_space(6.0);
                let label = if self.account.guest { "Sign in or create account" } else { "Sign out" };
                if ui.add(Button::new(label).min_size(vec2(w - 32.0, 38.0))).clicked() {
                    out = true;
                }
            });
        if save {
            self.data.settings = self.draft.clone();
            self.persist();
            open = false;
        }
        if wipe {
            self.stop();
            self.data.chats.clear();
            self.current = None;
            self.persist();
        }
        self.settings_open = open;
        if out {
            self.sign_out();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Attachments, menus, memory, login
// ---------------------------------------------------------------------------------------------

/// A picture / video preview / file chip. Click to open it.
fn attachment_view(ui: &mut Ui, a: &Attachment, c: &Colors, max: f32) -> egui::Response {
    let preview = match a.kind.as_str() {
        "image" => a.path.as_str(),
        "video" => a.thumb.as_str(),
        _ => "",
    };
    if preview.is_empty() || !std::path::Path::new(preview).exists() {
        let label = if a.kind == "doc" { a.name.clone() } else { format!("{}: {}", a.kind, a.name) };
        let (w, h) = if max <= 80.0 { (max, max) } else { (max.min(260.0), 44.0) };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        let p = ui.painter();
        p.rect(rect, CornerRadius::same(12), c.surface, Stroke::new(1.0, c.border), egui::StrokeKind::Inside);
        let font = egui::FontId::proportional(if max <= 80.0 { 11.0 } else { 14.0 });
        let galley = p.layout(label, font, c.text, rect.width() - 16.0);
        p.galley(pos2(rect.left() + 8.0, rect.center().y - galley.size().y.min(h - 8.0) / 2.0), galley, c.text);
        return resp;
    }
    let img = egui::Image::new(format!("file://{preview}"))
        .max_size(vec2(max, max.min(380.0)))
        .corner_radius(CornerRadius::same(12))
        .sense(Sense::click());
    let resp = ui.add(img);
    if a.kind == "video" {
        let m = resp.rect.center();
        let p = ui.painter();
        p.circle_filled(m, 22.0, Color32::from_black_alpha(150));
        p.add(Shape::convex_polygon(vec![m + vec2(-6.0, -10.0), m + vec2(-6.0, 10.0), m + vec2(11.0, 0.0)], Color32::WHITE, Stroke::NONE));
    }
    resp
}

/// Shimmering placeholder while an image / video is being made.
fn generating_box(ui: &mut Ui, kind: &str, c: &Colors, w: f32) {
    let video = kind == "video";
    let (rect, _) = ui.allocate_exact_size(vec2(w.min(360.0), if video { w.min(360.0) * 9.0 / 16.0 } else { w.min(360.0) }), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let pulse = (t * 2.0).sin() * 0.5 + 0.5;
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(14), c.surface2.gamma_multiply(0.6 + 0.4 * pulse));
    p.rect_stroke(rect, CornerRadius::same(14), Stroke::new(1.0, c.border), egui::StrokeKind::Inside);
    let label = match kind {
        "video" => "Creating your video... this can take a minute",
        "edit" => "Editing your picture...",
        _ => "Creating your image...",
    };
    p.text(rect.center(), Align2::CENTER_CENTER, label, egui::FontId::proportional(14.5), c.muted.gamma_multiply(0.6 + 0.4 * pulse));
    ui.ctx().request_repaint();
}

fn menu_row(ui: &mut Ui, title: &str, sub: &str, c: &Colors) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(250.0), 52.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() || resp.is_pointer_button_down_on() {
        p.rect_filled(rect, CornerRadius::same(12), c.surface2);
    }
    let dy = if sub.is_empty() { 0.0 } else { -9.0 };
    p.text(rect.left_center() + vec2(14.0, dy), Align2::LEFT_CENTER, title, egui::FontId::proportional(16.0), c.strong);
    if !sub.is_empty() {
        p.text(rect.left_center() + vec2(14.0, 10.0), Align2::LEFT_CENTER, sub, egui::FontId::proportional(12.5), c.muted);
    }
    resp
}

impl MysionApp {
    fn plus_menu(&mut self, ctx: &egui::Context, c: &Colors) {
        let mut close = false;
        let pos = pos2(self.plus_rect.left().max(8.0), self.plus_rect.top() - 10.0);
        let area = Area::new(Id::new("plus_menu")).order(Order::Foreground).pivot(Align2::LEFT_BOTTOM).fixed_pos(pos).show(ctx, |ui| {
            Frame::new()
                .fill(c.surface)
                .stroke(Stroke::new(1.0, c.border))
                .corner_radius(CornerRadius::same(18))
                .inner_margin(Margin::same(6))
                .shadow(egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(90) })
                .show(ui, |ui| {
                    ui.set_width(270.0);
                    if menu_row(ui, "Photos, videos & files", "Mysion can read, describe and edit them", c).clicked() {
                        if cfg!(target_os = "android") {
                            platform::pick_files();
                            self.poll_until = Some(Instant::now() + Duration::from_secs(300));
                        } else {
                            self.toast("Drag files onto the window to attach them");
                        }
                        close = true;
                    }
                    let img = format!("{} of {IMAGE_LIMIT} left this month", self.data.images_left());
                    if menu_row(ui, "Create image", &img, c).clicked() {
                        self.mode = Mode::Image;
                        close = true;
                    }
                    let vid = format!("{} of {VIDEO_LIMIT} left this month", self.data.videos_left());
                    if menu_row(ui, "Create video", &vid, c).clicked() {
                        self.mode = Mode::Video;
                        close = true;
                    }
                    let mem = format!("{} saved", self.data.memories.len());
                    if menu_row(ui, "Memory", &mem, c).clicked() {
                        self.memory_open = true;
                        close = true;
                    }
                });
        });
        // Tap anywhere else to dismiss.
        let pressed = ctx.input(|i| i.pointer.any_pressed());
        if pressed {
            if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                if !area.response.rect.contains(pos) && !self.plus_rect.contains(pos) {
                    close = true;
                }
            }
        }
        if close {
            self.plus_open = false;
        }
    }

    fn toast_view(&mut self, ctx: &egui::Context, c: &Colors) {
        let Some((text, at)) = self.toast.clone() else { return };
        if at.elapsed() > Duration::from_millis(2600) {
            self.toast = None;
            return;
        }
        let screen = ctx.content_rect();
        Area::new(Id::new("toast"))
            .order(Order::Tooltip)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(screen.center().x, (self.composer_top - 12.0).max(80.0)))
            .interactable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(c.strong)
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::symmetric(16, 9))
                    .show(ui, |ui| ui.label(RichText::new(text).color(c.bg).size(14.5)));
            });
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    fn memory_window(&mut self, ctx: &egui::Context, c: &Colors) {
        let screen = ctx.content_rect();
        let w = (screen.width() - 32.0).clamp(280.0, 480.0);
        let mut open = true;
        let mut delete: Option<u64> = None;
        let mut clear = false;
        egui::Window::new(RichText::new("Memory").strong().size(18.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([w, 0.0])
            .frame(Frame::window(&ctx.global_style()).corner_radius(CornerRadius::same(20)).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                ui.label(RichText::new("Mysion saves things you tell it to remember and uses them in later chats. Say \"remember that...\" or \"forget...\" in a chat.").size(13.5).color(c.muted));
                ui.add_space(8.0);
                if self.data.memories.is_empty() {
                    ui.label(RichText::new("Nothing saved yet.").color(c.muted));
                }
                ScrollArea::vertical().max_height((screen.height() * 0.5).min(360.0)).auto_shrink([false, true]).show(ui, |ui| {
                    for m in &self.data.memories {
                        Frame::new()
                            .fill(c.surface2)
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let del = 30.0;
                                    ui.add_sized([ui.available_width() - del - 8.0, 0.0], egui::Label::new(RichText::new(&m.text).color(c.text)).wrap());
                                    if ui.add(Button::new(RichText::new("×").size(18.0).color(c.muted)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE).min_size(vec2(del, 28.0))).clicked() {
                                        delete = Some(m.id);
                                    }
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} / {MEMORY_LIMIT}", self.data.memories.len())).size(13.0).color(c.muted));
                    if !self.data.memories.is_empty() && ui.add(Button::new(RichText::new("Clear all").color(c.danger))).clicked() {
                        clear = true;
                    }
                });
            });
        if let Some(id) = delete {
            self.data.memories.retain(|m| m.id != id);
            self.persist();
        }
        if clear {
            self.data.memories.clear();
            self.persist();
        }
        self.memory_open = open;
    }

    fn login_screen(&mut self, ui: &mut Ui, c: &Colors) {
        let w = (ui.available_width() - 48.0).clamp(240.0, 360.0);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(if self.ime_h > 1.0 { 12.0 } else { (ui.available_height() * 0.18).max(48.0) });
                let (rect, _) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
                for (r, a) in [(56.0, 10u8), (44.0, 16), (34.0, 24)] {
                    ui.painter().circle_filled(rect.center(), r, c.accent.gamma_multiply(a as f32 / 255.0));
                }
                ui.painter().circle_stroke(rect.center(), 28.0, Stroke::new(8.0, c.accent));
                ui.painter().circle_filled(rect.center(), 11.0, c.accent);
                ui.add_space(16.0);
                ui.label(RichText::new("Mysion").size(38.0).strong().color(c.strong));
                ui.label(RichText::new("Chat, create and remember.").size(16.5).color(c.muted));
                ui.add_space(34.0);

                if self.signing_in {
                    ui.add(egui::Spinner::new().size(26.0).color(c.accent));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Waiting for Google...").color(c.muted));
                    ui.add_space(8.0);
                    if ui.add(Button::new(RichText::new("Cancel").color(c.muted)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                        self.signing_in = false;
                        self.poll_until = None;
                    }
                } else {
                    // Continue with Google
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 54.0), Sense::click());
                    let p = ui.painter();
                    let fill = if resp.hovered() { Color32::from_rgb(0xf1, 0xf1, 0xf1) } else { Color32::WHITE };
                    p.rect_filled(rect, CornerRadius::same(27), fill);
                    p.text(rect.left_center() + vec2(26.0, 0.0), Align2::CENTER_CENTER, "G", egui::FontId::proportional(24.0), Color32::from_rgb(0x42, 0x85, 0xf4));
                    p.text(rect.center() + vec2(10.0, 0.0), Align2::CENTER_CENTER, "Continue with Google", egui::FontId::proportional(17.0), Color32::from_rgb(0x1f, 0x1f, 0x1f));
                    if resp.clicked() {
                        self.login_error.clear();
                        if platform::google_configured() {
                            self.signing_in = true;
                            self.poll_until = Some(Instant::now() + Duration::from_secs(180));
                            platform::start_google_sign_in();
                        } else {
                            self.login_error = "Google sign-in isn't set up in this build yet. The GOOGLE_CLIENT_ID secret is missing (see the README). You can continue as a guest for now.".into();
                        }
                    }
                    ui.add_space(12.0);
                    let guest = Button::new(RichText::new("Continue as guest").size(16.5).color(c.strong))
                        .fill(c.surface)
                        .stroke(Stroke::new(1.0, c.border))
                        .corner_radius(CornerRadius::same(27))
                        .min_size(vec2(w, 54.0));
                    if ui.add(guest).clicked() {
                        self.enter(Account::guest());
                    }
                }
                if !self.login_error.is_empty() {
                    ui.add_space(16.0);
                    ui.scope(|ui| {
                        ui.set_max_width(w);
                        ui.add(egui::Label::new(RichText::new(&self.login_error).color(c.danger).size(14.0)).wrap());
                    });
                }
                if !self.signing_in {
                    ui.add_space(18.0);
                    ui.label(RichText::new("or use an email").size(13.5).color(c.muted));
                    ui.add_space(8.0);
                    let email_id = Id::new("login_email");
                    let pass_id = Id::new("login_pass");
                    let (ef, pf) = ui.memory(|m| (m.has_focus(email_id), m.has_focus(pass_id)));
                    self.ime_email.sync(&mut self.form_email, ef, ime::Kind::Email);
                    self.ime_pass.sync(&mut self.form_pass, pf, ime::Kind::Password);
                    let e = ui.add(TextEdit::singleline(&mut self.form_email).id(email_id).hint_text("Email").desired_width(w).margin(Margin::symmetric(14, 12)));
                    ui.add_space(6.0);
                    let pw = ui.add(TextEdit::singleline(&mut self.form_pass).id(pass_id).password(true).hint_text("Password").desired_width(w).margin(Margin::symmetric(14, 12)));
                    if e.has_focus() || pw.has_focus() {
                        ui.ctx().request_repaint_after(Duration::from_millis(33));
                    }
                    ui.add_space(10.0);
                    let label = if self.form_signup { "Create account" } else { "Sign in" };
                    let go = Button::new(RichText::new(label).size(16.5).strong().color(c.accent_ink)).fill(c.accent).corner_radius(CornerRadius::same(27)).min_size(vec2(w, 50.0));
                    let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.add(go).clicked() || enter {
                        let r = if self.form_signup { auth::create(&self.form_email, &self.form_pass) } else { auth::login(&self.form_email, &self.form_pass) };
                        match r {
                            Ok(acc) => {
                                self.form_pass.clear();
                                self.enter(acc);
                            }
                            Err(e) => self.login_error = e,
                        }
                    }
                    let switch = if self.form_signup { "Already have an account? Sign in" } else { "New here? Create an account" };
                    if ui.add(Button::new(RichText::new(switch).size(14.0).color(c.accent)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                        self.form_signup = !self.form_signup;
                        self.login_error.clear();
                    }
                }
                ui.add_space(26.0);
                ui.scope(|ui| {
                    ui.set_max_width(w);
                    ui.add(egui::Label::new(RichText::new("Accounts are stored only on this phone: there is no password reset. Signing in keeps your chats and memories separate for each account on this device.").size(12.5).color(c.muted)).wrap());
                });
                ui.add_space(self.ime_h + 24.0);
            });
        });
    }
}
