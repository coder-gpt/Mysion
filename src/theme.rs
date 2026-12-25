//! Mysion look: Grok's near-black minimalism + ChatGPT's surfaces + Claude's warm coral accent.
use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

#[derive(Clone, Copy)]
pub struct Colors {
    pub bg: Color32,
    pub side: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub border: Color32,
    pub text: Color32,
    pub strong: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
    pub code_bg: Color32,
    pub danger: Color32,
}

/// Accent choices: (name, dark-theme colour, light-theme colour).
pub const ACCENTS: &[(&str, [u8; 3], [u8; 3])] = &[
    ("Coral", [0xd9, 0x77, 0x57], [0xc6, 0x61, 0x3f]),
    ("Ocean", [0x5b, 0x9b, 0xf0], [0x2f, 0x6f, 0xd6]),
    ("Forest", [0x5f, 0xbf, 0x8a], [0x2c, 0x8a, 0x58]),
    ("Violet", [0xa7, 0x8b, 0xfa], [0x7c, 0x5c, 0xe0]),
    ("Rose", [0xf0, 0x7a, 0xa6], [0xd0, 0x46, 0x7c]),
];

pub fn colors(light: bool, accent: u8) -> Colors {
    let (_, dk, lt) = ACCENTS[(accent as usize).min(ACCENTS.len() - 1)];
    let mut c = base_colors(light);
    let a = if light { lt } else { dk };
    c.accent = Color32::from_rgb(a[0], a[1], a[2]);
    c.accent_ink = if light { Color32::WHITE } else { Color32::from_rgb(0x12, 0x0c, 0x08) };
    c
}

fn base_colors(light: bool) -> Colors {
    if light {
        Colors {
            bg: Color32::from_rgb(0xfa, 0xf9, 0xf5),
            side: Color32::from_rgb(0xf3, 0xf1, 0xea),
            surface: Color32::from_rgb(0xff, 0xff, 0xff),
            surface2: Color32::from_rgb(0xef, 0xed, 0xe5),
            border: Color32::from_rgb(0xe2, 0xdf, 0xd4),
            text: Color32::from_rgb(0x2a, 0x29, 0x25),
            strong: Color32::from_rgb(0x12, 0x11, 0x0f),
            muted: Color32::from_rgb(0x6f, 0x6c, 0x63),
            accent: Color32::from_rgb(0xc6, 0x61, 0x3f),
            accent_ink: Color32::WHITE,
            code_bg: Color32::from_rgb(0xf3, 0xf1, 0xea),
            danger: Color32::from_rgb(0xc0, 0x3b, 0x2b),
        }
    } else {
        Colors {
            bg: Color32::from_rgb(0x0a, 0x0a, 0x0b),
            side: Color32::from_rgb(0x0e, 0x0e, 0x10),
            surface: Color32::from_rgb(0x15, 0x15, 0x17),
            surface2: Color32::from_rgb(0x1c, 0x1c, 0x1f),
            border: Color32::from_rgb(0x26, 0x26, 0x2a),
            text: Color32::from_rgb(0xdc, 0xdc, 0xe0),
            strong: Color32::from_rgb(0xf5, 0xf5, 0xf7),
            muted: Color32::from_rgb(0x8d, 0x8d, 0x95),
            accent: Color32::from_rgb(0xd9, 0x77, 0x57),
            accent_ink: Color32::from_rgb(0x1a, 0x0d, 0x08),
            code_bg: Color32::from_rgb(0x10, 0x10, 0x12),
            danger: Color32::from_rgb(0xef, 0x6b, 0x6b),
        }
    }
}

pub fn apply(ctx: &egui::Context, light: bool, accent: u8) {
    let c = colors(light, accent);
    let mut v = if light { Visuals::light() } else { Visuals::dark() };
    v.panel_fill = c.bg;
    v.window_fill = c.surface;
    v.extreme_bg_color = c.surface;
    v.faint_bg_color = c.surface2;
    v.window_stroke = Stroke::new(1.0, c.border);
    v.override_text_color = Some(c.text);
    v.hyperlink_color = c.accent;
    v.selection.bg_fill = c.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, c.accent);

    let r = CornerRadius::same(12);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.border);
    v.widgets.inactive.bg_fill = c.surface2;
    v.widgets.inactive.weak_bg_fill = c.surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, c.border);
    v.widgets.hovered.bg_fill = c.surface2;
    v.widgets.hovered.weak_bg_fill = c.surface2;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, c.accent.gamma_multiply(0.7));
    v.widgets.active.bg_fill = c.surface2;
    v.widgets.active.weak_bg_fill = c.surface2;
    v.widgets.active.bg_stroke = Stroke::new(1.0, c.accent);
    ctx.set_visuals(v);

    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 9.0);
        s.spacing.interact_size.y = 36.0;
        s.spacing.scroll.floating = true;
        for (_, f) in s.text_styles.iter_mut() {
            f.size = (f.size * 1.08).round();
        }
    });
}
