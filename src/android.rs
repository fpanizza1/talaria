//! Android: notifications are pushes from Hermes (hermes-plugin/talaria), posted by the Kotlin side
//! (`app.talaria.TalariaPushService`); `rune-notify` has no Android backend, and nothing of the app
//! runs in the background. A tapped notification reaches the UI here: `TalariaNotify.nativeOpenChat`
//! and `nativeOpenCron` hand it to the function [`on_open`] registered. `TalariaPush.nativeSetPush`
//! hands over this install's push registration (install id, FCM token, key) for [`on_push`]'s
//! function to send to Hermes.

use std::ptr;
use std::sync::Mutex;

use jni_sys::{JNIEnv, jclass, jstring};

/// What a tapped notification opens.
pub enum Open {
    /// A chat (session id): its reply finished, or it waits for an approval or an answer.
    Chat(String),
    /// The latest run of a scheduled task (its name).
    Cron(String),
}

type OpenFn = Box<dyn Fn(Open) + Send>;
/// Opens it in the UI, once the app has registered how; until then a tapped notification waits.
static OPEN: Mutex<(Option<OpenFn>, Option<Open>)> = Mutex::new((None, None));

/// Routes tapped notifications to `open`, including one tapped before the app started.
pub fn on_open(open: impl Fn(Open) + Send + 'static) {
    let mut slot = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(what) = slot.1.take() {
        open(what);
    }
    slot.0 = Some(Box::new(open));
}

fn open(what: Open) {
    let mut slot = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    match &slot.0 {
        Some(open) => open(what),
        None => slot.1 = Some(what),
    }
}

/// This install's push registration, as `/api/plugins/talaria/register` takes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Push {
    pub device: String,
    pub token: String,
    pub key: String,
    pub name: String,
}

type PushFn = Box<dyn Fn(Push) + Send>;
/// Hands it to the app, once the app has registered how; until then the newest one waits.
static PUSH: Mutex<(Option<PushFn>, Option<Push>)> = Mutex::new((None, None));

/// Routes push registrations to `set`, including one made before the app started.
pub fn on_push(set: impl Fn(Push) + Send + 'static) {
    let mut slot = PUSH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(push) = slot.1.take() {
        set(push);
    }
    slot.0 = Some(Box::new(set));
}

/// `TalariaPush.nativeSetPush(device, token, key, name)`: this install's push registration.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_talaria_TalariaPush_nativeSetPush(
    env: *mut JNIEnv,
    _class: jclass,
    device: jstring,
    token: jstring,
    key: jstring,
    name: jstring,
) {
    // SAFETY: called by ART with a valid env and live (or null) string references.
    let (device, token, key, name) = unsafe { (rust_string(env, device), rust_string(env, token), rust_string(env, key), rust_string(env, name)) };
    let (Some(device), Some(token), Some(key)) = (device, token, key) else { return };
    let push = Push { device, token, key, name: name.unwrap_or_default() };
    let mut slot = PUSH.lock().unwrap_or_else(|e| e.into_inner());
    match &slot.0 {
        Some(set) => set(push),
        None => slot.1 = Some(push),
    }
}

/// `TalariaNotify.nativeOpenChat(chat)`: a notification for `chat` was tapped.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_talaria_TalariaNotify_nativeOpenChat(env: *mut JNIEnv, _class: jclass, chat: jstring) {
    // SAFETY: called by ART with a valid env and a live (or null) string reference.
    if let Some(chat) = unsafe { rust_string(env, chat) } {
        open(Open::Chat(chat));
    }
}

/// `TalariaNotify.nativeOpenCron(job)`: a notification for scheduled task `job` was tapped.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_talaria_TalariaNotify_nativeOpenCron(env: *mut JNIEnv, _class: jclass, job: jstring) {
    // SAFETY: called by ART with a valid env and a live (or null) string reference.
    if let Some(job) = unsafe { rust_string(env, job) } {
        open(Open::Cron(job));
    }
}

/// A Rust string from a Java one (UTF-16).
unsafe fn rust_string(env: *mut JNIEnv, s: jstring) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: `env` is valid for this thread and `s` a live string reference.
    unsafe {
        let f = &**env;
        let len = (f.GetStringLength.unwrap())(env, s);
        let chars = (f.GetStringChars.unwrap())(env, s, ptr::null_mut());
        if chars.is_null() {
            return None;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(chars, len.max(0) as usize));
        (f.ReleaseStringChars.unwrap())(env, s, chars);
        Some(out)
    }
}
