//! Things only the Android shell (MainActivity.java) can do - Google sign-in, the file picker, the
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

fn string_of(env: &mut JNIEnv, v: JValueOwned) -> jni::errors::Result<Option<String>> {
    let obj = v.l()?;
    if obj.is_null() {
        return Ok(None);
    }
    let s: String = env.get_string(&JString::from(obj))?.into();
    Ok(Some(s))
}

/// Height of the on-screen keyboard in physical pixels (0 when hidden).
pub fn ime_height_px() -> f32 {
    with_activity(|env, a| env.call_method(a, "getImeHeight", "()I", &[])?.i()).unwrap_or(0).max(0) as f32
}

pub fn google_configured() -> bool {
    with_activity(|env, a| env.call_method(a, "isGoogleConfigured", "()Z", &[])?.z()).unwrap_or(false)
}

pub fn start_google_sign_in() {
    let _ = with_activity(|env, a| env.call_method(a, "startGoogleSignIn", "()V", &[])?.v());
}

pub fn sign_out() {
    let _ = with_activity(|env, a| env.call_method(a, "signOut", "()V", &[])?.v());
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

/// Make a preview picture for a video file; returns the picture's path.
pub fn video_thumb(path: &str) -> Option<String> {
    with_activity(|env, a| {
        let p = env.new_string(path)?;
        let r = env.call_method(a, "videoThumb", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&p)])?;
        string_of(env, r)
    })
    .flatten()
    .filter(|s| !s.is_empty())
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

/// Why Google sign-in failed (written by the Java side), if it did.
pub fn take_signin_error() -> Option<String> {
    let f = store::dir().join("signin_error.txt");
    let s = std::fs::read_to_string(&f).ok()?;
    let _ = std::fs::remove_file(f);
    Some(s.trim().to_owned()).filter(|s| !s.is_empty())
}
