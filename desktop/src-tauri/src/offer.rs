//! A webpage may neither trigger the prompt nor approve an installation.
//! Show it on the next focused, idle heartbeat, once per downloaded package.
use crate::{can_update, label, Shell, UpdateState, Updates};
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Manager};

static OFFERED: Mutex<Option<Instant>> = Mutex::new(None);

pub fn if_ready(app: &AppHandle) {
    let Some(stamp) = app.state::<Updates>().ready_stamp() else {
        return;
    };
    if OFFERED.lock().is_ok_and(|seen| *seen == Some(stamp)) || !can_update(app) {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = handle.get_webview_window("main") else {
            return;
        };
        let updater = handle.state::<Updates>();
        if updater.ready_stamp() != Some(stamp)
            || crate::frame::foreground(&window) != Some(true)
            || !can_update(&handle)
        {
            return;
        }
        let Ok(mut seen) = OFFERED.lock() else { return };
        if *seen == Some(stamp) {
            return;
        }
        *seen = Some(stamp);
        drop(seen);
        let lang = handle
            .state::<Shell>()
            .0
            .lock()
            .map(|s| s.lang)
            .unwrap_or("en");
        if confirm(
            label(lang, "offer"),
            label(lang, "later"),
            label(lang, "ready"),
        ) && updater.state() == UpdateState::Ready
            && updater.ready_stamp() == Some(stamp)
            && can_update(&handle)
        {
            updater.on_tray_click(&handle);
        }
    });
}

#[cfg(windows)]
fn confirm(message: &str, _: &str, _: &str) -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetActiveWindow() -> *mut std::ffi::c_void;
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            title: *const u16,
            flags: u32,
        ) -> i32;
    }
    let title: Vec<u16> = "SOFT.Connect".encode_utf16().chain([0]).collect();
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2. Enter defaults to Later.
    unsafe { MessageBoxW(GetActiveWindow(), text.as_ptr(), title.as_ptr(), 0x144) == 6 }
}

#[cfg(target_os = "macos")]
pub(super) fn confirm(message: &str, later: &str, install: &str) -> bool {
    use std::ffi::{c_char, CString};
    unsafe extern "C" {
        fn connect_offer_update(
            text: *const c_char,
            later: *const c_char,
            install: *const c_char,
        ) -> i32;
    }
    let [msg, no, yes] = [message, later, install].map(|s| CString::new(s).expect("static labels"));
    unsafe { connect_offer_update(msg.as_ptr(), no.as_ptr(), yes.as_ptr()) == 1 }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn confirm(_: &str, _: &str, _: &str) -> bool {
    false
}
