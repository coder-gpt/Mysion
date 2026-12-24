//! Android soft-keyboard bridge.
//!
//! winit 0.30 only forwards raw key and touch events on Android. Text typed on the on-screen
//! keyboard is delivered through GameActivity's text-input channel instead, which winit ignores,
//! so letters never reached egui. This bridge mirrors that IME buffer into our message string
//! (and pushes our edits back), so typing, deleting, autocorrect and clearing after send all work.

#[cfg(target_os = "android")]
use android_activity::{
    input::{ImeOptions, InputType, TextInputAction, TextInputState, TextSpan},
    AndroidApp,
};

#[cfg(target_os = "android")]
static APP: std::sync::OnceLock<AndroidApp> = std::sync::OnceLock::new();

/// Call once from `android_main`.
#[cfg(target_os = "android")]
pub fn init(app: &AndroidApp) {
    let _ = APP.set(app.clone());
    // Plain multi-line text, sentence capitalisation; Enter inserts a newline.
    app.set_ime_editor_info(
        InputType::TYPE_CLASS_TEXT | InputType::TYPE_TEXT_FLAG_CAP_SENTENCES | InputType::from_bits_retain(0x0002_0000),
        TextInputAction::None,
        ImeOptions::empty(),
    );
}

/// Which keyboard layout the focused field wants.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Chat,
    Email,
    Password,
    Number,
}

/// Switch the keyboard layout (email keys, no autocorrect for passwords, ...).
#[cfg(target_os = "android")]
pub fn set_kind(kind: Kind) {
    let Some(app) = APP.get() else { return };
    let bits = match kind {
        Kind::Chat => InputType::TYPE_CLASS_TEXT | InputType::TYPE_TEXT_FLAG_CAP_SENTENCES | InputType::from_bits_retain(0x0002_0000),
        Kind::Email => InputType::from_bits_retain(0x0000_0021),
        Kind::Password => InputType::from_bits_retain(0x0000_0081),
        Kind::Number => InputType::from_bits_retain(0x0000_0002),
    };
    app.set_ime_editor_info(bits, TextInputAction::None, ImeOptions::empty());
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn set_kind(_kind: Kind) {}

#[derive(Default)]
pub struct Bridge {
    /// This field had keyboard focus last frame.
    active: bool,
    /// The text both sides agreed on at the last sync.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    last: String,
}

impl Bridge {
    /// Call once per frame before drawing the text box.
    #[cfg(target_os = "android")]
    /// Give the keyboard this text with the selection `start..end` (in characters).
    pub fn push(&mut self, buf: &str, start: usize, end: usize) {
        self.active = true;
        self.last = buf.to_owned();
        let Some(app) = APP.get() else { return };
        let units = |n: usize| buf.chars().take(n).map(|c| c.len_utf16()).sum::<usize>();
        app.set_text_input_state(TextInputState {
            text: buf.to_owned(),
            selection: TextSpan { start: units(start), end: units(end) },
            compose_region: None,
        });
    }

    #[cfg(target_os = "android")]
    pub fn sync(&mut self, buf: &mut String, focused: bool, kind: Kind) -> Option<usize> {
        let app = APP.get()?;
        if !focused {
            self.active = false;
            return None;
        }
        if !self.active {
            // Focus just arrived: hand this field's text to the keyboard.
            self.active = true;
            set_kind(kind);
            let end = buf.encode_utf16().count();
            app.set_text_input_state(TextInputState { text: buf.clone(), selection: TextSpan { start: end, end }, compose_region: None });
            self.last = buf.clone();
            return None;
        }
        let mut moved = None;
        let state = app.text_input_state();
        if state.text != self.last {
            // The keyboard changed the text (typing, deleting, autocorrect).
            *buf = state.text.clone();
            // Put egui's caret where the keyboard's caret is (after the typed text).
            let mut units = 0;
            let mut chars = 0;
            for ch in state.text.chars() {
                if units >= state.selection.end {
                    break;
                }
                units += ch.len_utf16();
                chars += 1;
            }
            moved = Some(chars);
            self.last = state.text;
        } else if *buf != self.last {
            // We changed it (message sent and cleared, hardware key, ...): tell the keyboard.
            let end = buf.encode_utf16().count();
            app.set_text_input_state(TextInputState {
                text: buf.clone(),
                selection: TextSpan { start: end, end },
                compose_region: None,
            });
            self.last = buf.clone();
            moved = Some(buf.chars().count());
        }
        moved
    }

    #[cfg(not(target_os = "android"))]
    /// Give the keyboard this text with the selection `start..end` (in characters).
    pub fn push(&mut self, _buf: &str, _start: usize, _end: usize) {
        self.active = true;
    }

    #[cfg(not(target_os = "android"))]
    pub fn sync(&mut self, _buf: &mut String, _focused: bool, _kind: Kind) -> Option<usize> {
        let _ = &self.active;
        None
    }
}

/// Move egui's text caret to `index` (in characters) for the field with this id.
pub fn put_caret(ctx: &eframe::egui::Context, id: eframe::egui::Id, index: usize) {
    use eframe::egui::text::{CCursor, CCursorRange};
    let mut state = eframe::egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(index))));
    state.store(ctx, id);
}

/// Select `start..end` (characters) in the field with this id.
pub fn put_selection(ctx: &eframe::egui::Context, id: eframe::egui::Id, start: usize, end: usize) {
    use eframe::egui::text::{CCursor, CCursorRange};
    let mut state = eframe::egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(start), CCursor::new(end))));
    state.store(ctx, id);
}

/// The current selection (start <= end, in characters); start == end is just a caret.
pub fn get_selection(ctx: &eframe::egui::Context, id: eframe::egui::Id) -> Option<(usize, usize)> {
    let r = eframe::egui::TextEdit::load_state(ctx, id)?.cursor.char_range()?;
    let (a, b) = (r.primary.index, r.secondary.index);
    Some((a.min(b).into(), a.max(b).into()))
}
