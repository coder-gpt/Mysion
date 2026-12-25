//! Things only the Android shell (MainActivity.java) can do - the file picker, the
//! keyboard height, opening media - behind plain functions. On desktop they are harmless no-ops.
use std::sync::OnceLock;

use jni::{
    objects::{JObject, JString, JValue, JValueOwned},
    JNIEnv, JavaVM,
};
use serde::Deserialize;

use crate::store;

/// A file the user picked (already copied into the app's private storage by the Java side).
#[derive(Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Picked {
    pub kind: String,
    pub path: String,
    pub name: String,
    pub mime: String,
    pub thumb: String,
}

/// (JavaVM*, activity jobject) as integers, set once from `android_main`.
static PTRS: OnceLock<(usize, usize)> = OnceLock::new();

#[cfg(target_os = "android")]
pub fn init(app: &android_activity::AndroidApp) {
    let _ = PTRS.set((app.vm_as_ptr() as usize, app.activity_as_ptr() as usize));
}

/// Run `f` with a JNI env and the MainActivity. `None` when not on Android or on any JNI error.
fn with_activity<R>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<R>) -> Option<R> {
    let (vm, act) = *PTRS.get()?;
    let vm = unsafe { JavaVM::from_raw(vm as *mut jni::sys::JavaVM) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { JObject::from_raw(act as jni::sys::jobject) };
    let r = f(&mut env, &activity);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    r.ok()
}

/// Height of the on-screen keyboard in physical pixels (0 when hidden).
pub fn ime_height_px() -> f32 {
    with_activity(|env, a| env.call_method(a, "getImeHeight", "()I", &[])?.i()).unwrap_or(0).max(0) as f32
}

/// Open the system file picker (photos, videos, documents).
pub fn pick_files() {
    let _ = with_activity(|env, a| env.call_method(a, "pickFiles", "()V", &[])?.v());
}

pub fn open_media(path: &str, mime: &str) {
    let done = with_activity(|env, a| {
        let p = env.new_string(path)?;
        let m = env.new_string(mime)?;
        env.call_method(a, "openMedia", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&p), JValue::Object(&m)])?.v()
    });
    #[cfg(not(target_os = "android"))]
    if done.is_none() {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
    #[cfg(target_os = "android")]
    let _ = done;
}

/// Copy a picture/video into the phone's gallery. Returns whether it worked.
pub fn save_to_gallery(path: &str, mime: &str) -> bool {
    with_activity(|env, a| {
        let p = env.new_string(path)?;
        let m = env.new_string(mime)?;
        env.call_method(a, "saveToGallery", "(Ljava/lang/String;Ljava/lang/String;)Z", &[JValue::Object(&p), JValue::Object(&m)])?.z()
    })
    .unwrap_or(false)
}

/// Files the Java picker has finished importing (each is a small JSON file in `inbox/`).
pub fn take_inbox() -> Vec<Picked> {
    let dir = store::dir().join("inbox");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        if let Some(p) = std::fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str::<Picked>(&s).ok()) {
            if !p.path.is_empty() {
                out.push(p);
            }
        }
        let _ = std::fs::remove_file(f);
    }
    out
}

/// Put text on the system clipboard. Falls back to egui's clipboard on desktop.
pub fn copy_text(ctx: &eframe::egui::Context, text: &str) {
    let done = with_activity(|env, a| {
        let t = env.new_string(text)?;
        env.call_method(a, "copyText", "(Ljava/lang/String;)V", &[JValue::Object(&t)])?.v()
    });
    if done.is_none() {
        ctx.copy_text(text.to_owned());
    }
}

/// Start installing a downloaded APK. Returns false if the user first has to allow installs
/// from Mysion (Android then opens that settings page).
pub fn install_apk(path: &str) -> bool {
    with_activity(|env, a| {
        let p = env.new_string(path)?;
        env.call_method(a, "installApk", "(Ljava/lang/String;)Z", &[JValue::Object(&p)])?.z()
    })
    .unwrap_or(false)
}

/// True in the Google Play build, which must not update itself (Play does that).
pub fn is_store_build() -> bool {
    with_activity(|env, a| env.call_method(a, "isStoreBuild", "()Z", &[])?.z()).unwrap_or(false)
}

fn string_of(env: &mut JNIEnv, v: JValueOwned) -> jni::errors::Result<Option<String>> {
    let obj = v.l()?;
    if obj.is_null() {
        return Ok(None);
    }
    let s: String = env.get_string(&JString::from(obj))?.into();
    Ok(Some(s))
}

fn call_string(method: &str) -> Option<String> {
    with_activity(|env, a| {
        let r = env.call_method(a, method, "()Ljava/lang/String;", &[])?;
        string_of(env, r)
    })
    .flatten()
}

fn call_void(method: &str) {
    let _ = with_activity(|env, a| env.call_method(a, method, "()V", &[])?.v());
}

fn call_void_str(method: &str, arg: &str) {
    let _ = with_activity(|env, a| {
        let t = env.new_string(arg)?;
        env.call_method(a, method, "(Ljava/lang/String;)V", &[JValue::Object(&t)])?.v()
    });
}

/// Text on the system clipboard (Android only; desktop pastes arrive as egui paste events).
pub fn clipboard_text() -> Option<String> {
    call_string("getClipboardText").filter(|s| !s.is_empty())
}

// ---- attach: photos gallery, camera ----

/// One picture / video in the custom gallery.
#[derive(Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct GalleryItem {
    pub uri: String,
    pub kind: String,
    pub thumb: String,
    pub name: String,
}

/// Start the photo gallery. Returns true when the in-app gallery will fill `gallery/index.json`
/// (read it with `take_gallery`); false when the system photo picker was used instead.
pub fn open_gallery() -> bool {
    let d = store::dir().join("gallery");
    let _ = std::fs::remove_file(d.join("index.json"));
    let _ = std::fs::remove_file(d.join("error.txt"));
    with_activity(|env, a| env.call_method(a, "openGallery", "()Z", &[])?.z()).unwrap_or(false)
}

pub fn take_gallery() -> Option<Vec<GalleryItem>> {
    let f = store::dir().join("gallery").join("index.json");
    let items: Vec<GalleryItem> = serde_json::from_str(&std::fs::read_to_string(&f).ok()?).ok()?;
    let _ = std::fs::remove_file(f);
    Some(items)
}

/// Set when gallery access was refused (the system photo picker is opened instead).
pub fn gallery_error() -> Option<String> {
    let f = store::dir().join("gallery").join("error.txt");
    let s = std::fs::read_to_string(&f).ok()?;
    let _ = std::fs::remove_file(f);
    Some(s.trim().to_owned())
}

/// Copy the chosen gallery items into the app (they appear via `take_inbox`).
pub fn import_gallery(uris: &[String]) {
    call_void_str("importUris", &uris.join("\n"));
}

pub fn open_camera() {
    call_void("openCamera");
}

// ---- voice chat: speech recognition + text to speech (Android system services) ----

pub fn voice_available() -> bool {
    with_activity(|env, a| env.call_method(a, "isVoiceAvailable", "()Z", &[])?.z()).unwrap_or(false)
}

pub fn voice_start() {
    call_void("voiceStart");
}

pub fn voice_stop() {
    call_void("voiceStop");
}

pub fn voice_speak(text: &str) {
    call_void_str("voiceSpeak", text);
}

pub fn voice_stop_speaking() {
    call_void("voiceStopSpeaking");
}

/// "idle", "listening", "permission", "speaking", "denied" or "error".
pub fn voice_state() -> String {
    call_string("getVoiceState").unwrap_or_else(|| "idle".into())
}

pub fn voice_partial() -> String {
    call_string("getVoicePartial").unwrap_or_default()
}

/// The finished transcript, once (empty when there is none yet).
pub fn voice_take_final() -> String {
    call_string("takeVoiceFinal").unwrap_or_default()
}

pub fn voice_error() -> String {
    call_string("getVoiceError").unwrap_or_default()
}

/// Microphone loudness 0..1 for the animation.
pub fn voice_level() -> f32 {
    with_activity(|env, a| env.call_method(a, "getVoiceLevel", "()F", &[])?.f()).unwrap_or(0.0).clamp(0.0, 1.0)
}

/// Open a web page in the phone's browser.
pub fn open_url(url: &str) {
    call_void_str("openUrl", url);
}
