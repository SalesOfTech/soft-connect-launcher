//! OS shortcuts are fixed section identifiers, never URLs, chat names or user data.

#[cfg(any(windows, target_os = "macos"))]
const SECTIONS: [&str; 4] = ["chats", "voice", "tickets", "tasks"];

#[cfg(any(windows, target_os = "macos"))]
fn titles(app: &tauri::AppHandle) -> [&'static str; 4] {
    use tauri::Manager;
    let shell = app.state::<crate::Shell>();
    let lang = shell.0.lock().map(|s| s.lang).unwrap_or("en");
    SECTIONS.map(|section| crate::label(lang, section))
}

/// Windows requires process identity before the first window or Shell integration.
pub fn prepare() {
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn connect_shortcuts_prepare();
        }
        // SAFETY: the native helper only sets the fixed application identifier.
        unsafe { connect_shortcuts_prepare() };
    }
}

/// Call during setup and whenever the UI language changes.
pub fn init(app: &tauri::AppHandle) {
    #[cfg(windows)]
    {
        use std::{sync::Mutex, thread};

        unsafe extern "C" {
            fn connect_shortcuts_windows(labels: *const *const u16);
        }

        // COM must not interfere with WebView2's apartment. Serialize updates and
        // read the latest language under this lock, even if workers start out of order.
        static PUBLISH: Mutex<()> = Mutex::new(());
        let handle = app.clone();
        let _ = thread::Builder::new()
            .name("connect-jump-list".into())
            .spawn(move || {
                let Ok(_guard) = PUBLISH.lock() else { return };
                let labels =
                    titles(&handle).map(|s| s.encode_utf16().chain([0]).collect::<Vec<_>>());
                let pointers = labels.each_ref().map(|s| s.as_ptr());
                // SAFETY: all four UTF-16 strings live through the synchronous COM call.
                unsafe { connect_shortcuts_windows(pointers.as_ptr()) };
            });
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, CString};

        unsafe extern "C" {
            fn connect_shortcuts_macos(labels: *const *const c_char, open: extern "C" fn(u32));
        }

        extern "C" fn open(index: u32) {
            if let Some(section) = SECTIONS.get(index as usize) {
                let _ = std::panic::catch_unwind(|| crate::open_section(section));
            }
        }

        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let labels = titles(&handle).map(CString::new);
            let [Ok(a), Ok(b), Ok(c), Ok(d)] = labels else {
                return;
            };
            let pointers = [a.as_ptr(), b.as_ptr(), c.as_ptr(), d.as_ptr()];
            // SAFETY: AppKit copies all titles now. The callback has process lifetime.
            unsafe { connect_shortcuts_macos(pointers.as_ptr(), open) };
        });
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = app;
}
