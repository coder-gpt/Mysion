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

#[derive(Default)]
pub struct Bridge {
    /// The text both sides agreed on at the last sync.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    last: String,
}

impl Bridge {
    /// Call once per frame before drawing the text box.
    #[cfg(target_os = "android")]
    pub fn sync(&mut self, buf: &mut String) {
        let Some(app) = APP.get() else { return };
        let state = app.text_input_state();
        if state.text != self.last {
            // The keyboard changed the text (typing, deleting, autocorrect).
            *buf = state.text.clone();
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
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn sync(&mut self, _buf: &mut String) {}
}
