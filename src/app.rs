use std::time::Duration;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{channel, Receiver, Sender},
    Arc,
};

use eframe::egui::{
    self, vec2, Align, Align2, Area, Button, CentralPanel, Color32, CornerRadius, Frame, Id, Layout, Margin, Order,
    Panel, pos2, Rect, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, Ui,
};

use crate::{
    api::{self, Event, MODELS},
    ime, markdown,
    store::{self, Chat, Data, Msg, MONTHLY_LIMIT},
    theme::{self, Colors},
};

const WIDE: f32 = 820.0;
const COLUMN: f32 = 760.0;
/// Extra room above the top bar on Android, where the app is full screen (camera cut-outs).
const TOP_INSET: i8 = if cfg!(target_os = "android") { 18 } else { 8 };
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

pub struct MysionApp {
    data: Data,
    current: Option<u64>,
    input: String,
    search: String,
    drawer: bool,
    settings_open: bool,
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
}

impl MysionApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let mut data = store::load();
        if !MODELS.iter().any(|m| m.0 == data.settings.model) {
            data.settings.model = MODELS[0].0.to_owned();
        }
        let (tx, rx) = channel();
        // A reply that was cut off by closing the app has no text; drop the empty placeholder.
        for chat in &mut data.chats {
            if chat.messages.last().is_some_and(|m| !m.user && m.text.is_empty()) {
                chat.messages.pop();
            }
        }
        // Reopen the most recent chat so the conversation is there when the app starts.
        let latest = data.chats.iter().max_by_key(|c| c.updated).map(|c| c.id);
        Self {
            draft: data.settings.clone(),
            data,
            current: latest,
            input: String::new(),
            search: String::new(),
            drawer: false,
            settings_open: false,
            streaming: None,
            tx,
            rx,
            applied_light: None,
            scroll_to_bottom: true,
            reveal_chat: None,
            shown: 0.0,
            ime: ime::Bridge::default(),
        }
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
        store::save(&self.data);
    }

    fn new_chat(&mut self) {
        self.stop();
        self.current = None;
        self.drawer = false;
    }

    fn stop(&mut self) {
        self.reveal_chat = None;
        if let Some(s) = self.streaming.take() {
            s.cancel.store(true, Ordering::Relaxed);
            // Drop the empty placeholder if nothing streamed in.
            if let Some(chat) = self.chat_mut(s.chat_id) {
                if chat.messages.last().is_some_and(|m| !m.user && m.text.is_empty()) {
                    chat.messages.pop();
                }
            }
            self.persist();
        }
    }

    fn send(&mut self, ctx: &egui::Context, text: &str) {
        let text = text.trim();
        if text.is_empty() || self.streaming.is_some() || self.data.limit_reached() {
            return;
        }
        let id = match self.current {
            Some(id) => id,
            None => {
                let id = store::now() * 1000 + (self.data.chats.len() as u64 % 1000);
                let title: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
                self.data.chats.insert(0, Chat { id, title, messages: vec![], updated: store::now(), titled: false });
                self.current = Some(id);
                id
            }
        };
        let req = {
            let chat = self.chat_mut(id).expect("chat exists");
            chat.messages.push(Msg { user: true, text: text.to_owned(), error: false });
            chat.updated = store::now();
            let history = chat.messages.iter().map(|m| (m.user, m.text.clone())).collect();
            chat.messages.push(Msg { user: false, text: String::new(), error: false });
            history
        };
        self.data.count_message();
        self.reveal_chat = Some(id);
        self.shown = 0.0;
        let request = api::Request { model: self.data.settings.model.clone(), history: req };
        let cancel = Arc::new(AtomicBool::new(false));
        self.streaming = Some(Streaming { chat_id: id, cancel: cancel.clone() });
        self.scroll_to_bottom = true;
        self.persist();
        api::spawn(ctx.clone(), id, request, cancel, self.tx.clone());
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
            self.send(ctx, &last.text);
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok((id, ev)) = self.rx.try_recv() {
            if let Event::Title(t) = ev {
                if let Some(c) = self.chat_mut(id) {
                    c.title = t;
                }
                self.persist();
                continue;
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
                    let mut want_title = None;
                    if let Some(c) = self.chat_mut(id) {
                        c.updated = store::now();
                        if !c.titled && c.messages.len() == 2 {
                            c.titled = true;
                            want_title = Some((c.messages[0].text.clone(), c.messages[1].text.clone()));
                        }
                    }
                    self.persist();
                    if let Some((user, answer)) = want_title {
                        api::spawn_title(ctx.clone(), id, user, answer, self.tx.clone());
                    }
                }
                Event::Title(_) => {}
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
            }
        }
    }
}

impl eframe::App for MysionApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.applied_light != Some(self.data.settings.light) {
            theme::apply(&ctx, self.data.settings.light);
            self.applied_light = Some(self.data.settings.light);
        }
        let c = self.colors();
        let wide = ui.available_width() >= WIDE;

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

        Panel::bottom("composer")
            .frame(Frame::new().fill(c.bg).inner_margin(Margin { left: 12, right: 12, top: 4, bottom: 10 }))
            .show_separator_line(false)
            .show(ui, |ui| self.composer(ui, &c));

        CentralPanel::default()
            .frame(Frame::new().fill(c.bg))
            .show(ui, |ui| self.conversation(ui, &c));

        // Background threads can't always wake the Android event loop, so poll while a reply is
        // streaming or being typed out; otherwise the screen only updates on the next touch.
        if self.streaming.is_some() || self.reveal_chat.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        if !wide && self.drawer {
            self.drawer_overlay(&ctx, &c);
        }
        if self.settings_open {
            self.settings_window(&ctx, &c);
        }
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
                                        ui.add(egui::Label::new(RichText::new(&m.text).size(16.0).color(c.strong)).wrap());
                                    });
                            });
                        } else {
                            ui.horizontal_top(|ui| {
                                logo(ui, 26.0, c);
                                ui.vertical(|ui| {
                                    ui.set_width(col - 38.0);
                                    if m.text.is_empty() && typing && i == last {
                                        thinking(ui, c);
                                    } else if m.error {
                                        Frame::new()
                                            .stroke(Stroke::new(1.0, c.danger))
                                            .fill(c.danger.gamma_multiply(0.1))
                                            .corner_radius(CornerRadius::same(12))
                                            .inner_margin(Margin::symmetric(12, 9))
                                            .show(ui, |ui| ui.label(RichText::new(&m.text).color(c.danger)));
                                    } else {
                                        markdown::render(ui, &m.text, c);
                                    }
                                    if i == last && !typing && !m.text.is_empty() {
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
        self.ime.sync(&mut self.input);

        // Desktop: Enter sends, Shift+Enter inserts a newline. On touch devices Enter is a newline.
        #[cfg(not(target_os = "android"))]
        if ui.memory(|m| m.has_focus(input_id)) && !busy {
            let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if enter {
                submit = true;
            }
        }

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
                    let edit = ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut self.input)
                                .id(input_id)
                                .hint_text("Ask Mysion anything...")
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
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let enabled = busy || (!self.input.trim().is_empty() && !limit_hit);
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
                                self.stop();
                            } else if enabled {
                                submit = true;
                            }
                        }
                        #[cfg(not(target_os = "android"))]
                        ui.label(RichText::new("Enter to send · Shift+Enter for new line").size(12.0).color(c.muted));
                    });
                });
        });

        if submit && !busy && !limit_hit {
            let text = std::mem::take(&mut self.input);
            self.send(&ctx, &text);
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
        egui::Window::new(RichText::new("Settings").strong().size(18.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([w, 0.0])
            .frame(Frame::window(&ctx.global_style()).corner_radius(CornerRadius::same(20)).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                ui.label(format!("Usage this month: {} / {} messages", self.data.used(), MONTHLY_LIMIT));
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
    }
}
