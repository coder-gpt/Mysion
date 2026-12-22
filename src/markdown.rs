#![allow(deprecated)]
//! A small Markdown renderer for chat replies (headings, lists, quotes, code, bold/italic/inline code).
use eframe::egui::{
    self, text::LayoutJob, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, RichText, Stroke,
    TextFormat, Ui,
};

use crate::theme::Colors;

pub fn render(ui: &mut Ui, src: &str, c: &Colors) {
    let size = 16.0;
    let mut lines = src.lines().peekable();
    let mut para: Vec<&str> = Vec::new();

    macro_rules! flush {
        () => {
            if !para.is_empty() {
                let text = para.join("\n");
                label(ui, &text, size, c, c.text, false);
                para.clear();
            }
        };
    }

    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            flush!();
            let lang = rest.trim().to_string();
            let mut code: Vec<&str> = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push(l);
            }
            code_block(ui, &lang, &code.join("\n"), c);
        } else if t.is_empty() {
            flush!();
        } else if let Some((level, rest)) = heading(t) {
            flush!();
            ui.add_space(4.0);
            let s = match level { 1 => 24.0, 2 => 21.0, 3 => 18.5, _ => 17.0 };
            label(ui, rest, s, c, c.strong, true);
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
            flush!();
            bullet(ui, "•", rest, size, c);
        } else if let Some((num, rest)) = numbered(t) {
            flush!();
            bullet(ui, &format!("{num}."), rest, size, c);
        } else if let Some(rest) = t.strip_prefix('>') {
            flush!();
            let resp = Frame::new()
                .inner_margin(Margin { left: 12, right: 0, top: 2, bottom: 2 })
                .show(ui, |ui| label(ui, rest.trim_start(), size, c, c.muted, false));
            let r = resp.response.rect;
            ui.painter().line_segment(
                [r.left_top() + egui::vec2(2.0, 0.0), r.left_bottom() + egui::vec2(2.0, 0.0)],
                Stroke::new(3.0, c.accent),
            );
        } else if t.chars().all(|ch| ch == '-' || ch == '*' || ch == '_') && t.len() >= 3 {
            flush!();
            ui.separator();
        } else {
            para.push(line);
        }
    }
    flush!();
}

fn heading(t: &str) -> Option<(usize, &str)> {
    let n = t.chars().take_while(|&c| c == '#').count();
    if (1..=4).contains(&n) && t[n..].starts_with(' ') {
        Some((n, t[n..].trim()))
    } else {
        None
    }
}

fn numbered(t: &str) -> Option<(&str, &str)> {
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &t[digits..];
    let rest = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?;
    Some((&t[..digits], rest))
}

fn bullet(ui: &mut Ui, mark: &str, text: &str, size: f32, c: &Colors) {
    ui.horizontal_top(|ui| {
        ui.add_space(6.0);
        ui.label(RichText::new(mark).color(c.accent).size(size));
        ui.vertical(|ui| label(ui, text, size, c, c.text, false));
    });
}

fn code_block(ui: &mut Ui, lang: &str, code: &str, c: &Colors) {
    Frame::new()
        .fill(c.code_bg)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            Frame::new().inner_margin(Margin { left: 12, right: 6, top: 4, bottom: 4 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(if lang.is_empty() { "code" } else { lang }).monospace().size(12.0).color(c.muted));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let id = egui::Id::new(("copied", code.len(), lang.len()));
                        let now = ui.input(|i| i.time);
                        let copied = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|t| now - t < 1.5);
                        let label = if copied { "Copied" } else { "Copy" };
                        if ui.add(egui::Button::new(RichText::new(label).size(13.0).color(c.text)).fill(c.surface2).corner_radius(egui::CornerRadius::same(8)).min_size(egui::vec2(60.0, 28.0))).clicked() {
                            crate::platform::copy_text(ui.ctx(), code);
                            ui.data_mut(|d| d.insert_temp(id, now));
                        }
                        if copied {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                        }
                    });
                });
            });
            ui.separator();
            egui::ScrollArea::horizontal().id_salt(code.len() ^ lang.len()).show(ui, |ui| {
                Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(code).monospace().size(13.5).color(c.text)).extend());
                });
            });
        });
}

/// A wrapped label with inline `**bold**`, `*italic*` and `` `code` `` support.
fn label(ui: &mut Ui, text: &str, size: f32, c: &Colors, color: Color32, strong: bool) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    let base = TextFormat {
        font_id: FontId::new(size, FontFamily::Proportional),
        color,
        line_height: Some(size * 1.5),
        ..Default::default()
    };
    let (mut bold, mut ital, mut code) = (strong, false, false);
    let mut buf = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;

    let flush = |job: &mut LayoutJob, buf: &mut String, bold: bool, ital: bool, code: bool| {
        if buf.is_empty() {
            return;
        }
        let mut f = base.clone();
        if bold {
            f.color = c.strong;
        }
        f.italics = ital;
        if code {
            f.font_id = FontId::new(size * 0.9, FontFamily::Monospace);
            f.background = c.surface2;
            f.color = c.strong;
        }
        job.append(buf, 0.0, f);
        buf.clear();
    };

    while i < chars.len() {
        let ch = chars[i];
        if code {
            if ch == '`' {
                flush(&mut job, &mut buf, bold, ital, true);
                code = false;
            } else {
                buf.push(ch);
            }
        } else if ch == '`' {
            flush(&mut job, &mut buf, bold, ital, false);
            code = true;
        } else if ch == '*' && chars.get(i + 1) == Some(&'*') {
            flush(&mut job, &mut buf, bold, ital, false);
            bold = !bold;
            i += 1;
        } else if ch == '*' && chars.get(i + 1).is_some_and(|n| !n.is_whitespace()) || (ch == '*' && ital) {
            flush(&mut job, &mut buf, bold, ital, false);
            ital = !ital;
        } else {
            buf.push(ch);
        }
        i += 1;
    }
    flush(&mut job, &mut buf, bold, ital, code);
    ui.add(egui::Label::new(job).wrap());
}
