use serde::Deserialize;
use tauri::WebviewWindow;

// WebView2 can give keyboard focus to a child HWND. The native frame's
// WM_KILLFOCUS alone does not mean the user switched to a different app.
pub fn foreground(window: &WebviewWindow) -> Option<bool> {
    if !window.is_visible().ok()? || window.is_minimized().ok()? {
        return Some(false);
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "user32")]
        extern "system" {
            fn GetForegroundWindow() -> *mut c_void;
            fn IsChild(parent: *mut c_void, child: *mut c_void) -> i32;
        }
        let frame = window.hwnd().ok()?.0;
        // Only compare OS handles. Owned dialogs and other top-level windows
        // in this process must not be able to authorize a main-window action.
        let active = unsafe { GetForegroundWindow() };
        if active.is_null() || frame.is_null() {
            return None;
        }
        Some(active == frame || unsafe { IsChild(frame, active) != 0 })
    }
    #[cfg(not(windows))]
    window.is_focused().ok()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Ready,
    Minimize,
    Drag,
    Maximize,
    Maximized,
    Fullscreen,
    Full,
    Hide,
}

pub fn script() -> String {
    include_str!("titlebar.js")
        .replace(
            "__CONNECT_MAC__",
            if cfg!(target_os = "macos") {
                "true"
            } else {
                "false"
            },
        )
        .replace("__CONNECT_LABELS__", include_str!("strings.json"))
}

// The default macOS View item targets NSWindow.toggleFullScreen directly.
// Route it through the same window API as the green control so Tao can
// temporarily restore the titled/resizable mask of a borderless window.
#[cfg(target_os = "macos")]
pub fn setup_fullscreen(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::{menu::MenuItem, Manager};
    let Some(menu) = app.menu() else {
        return Ok(());
    };
    for item in menu.items()? {
        let Some(view) = item.as_submenu() else {
            continue;
        };
        if view.text()? != "View" || view.items()?.len() != 1 {
            continue;
        }
        let toggle = MenuItem::with_id(
            app,
            "connect-fullscreen",
            "Toggle Full Screen",
            true,
            Some("Control+Command+F"),
        )?;
        view.insert(&toggle, 0)?;
        view.remove_at(1)?;
        app.on_menu_event(|app, event| {
            if event.id.as_ref() == "connect-fullscreen" {
                if let Some(window) = app
                    .get_webview_window("main")
                    .filter(|w| w.is_focused().unwrap_or(false))
                {
                    handle(&window, Action::Fullscreen);
                }
            }
        });
        break;
    }
    Ok(())
}

// Only window controls on the verified main WebView. No close/quit, navigation,
// generic invoke, file or monitor commands are exposed to the web application.
pub fn handle(window: &WebviewWindow, action: Action) -> bool {
    match action {
        Action::Ready => window.set_decorations(false),
        Action::Drag if window.is_fullscreen().unwrap_or(false) => return false,
        Action::Drag => window.start_dragging(),
        Action::Minimize => window.minimize(),
        Action::Hide => window.hide(),
        Action::Maximized => return window.is_maximized().unwrap_or(false),
        Action::Full => return window.is_fullscreen().unwrap_or(false),
        #[cfg(target_os = "macos")]
        Action::Fullscreen => {
            extern "C" {
                fn connect_remember_frame(window: *mut std::ffi::c_void);
            }
            let main = window.clone();
            window.run_on_main_thread(move || {
                let Ok(current) = main.is_fullscreen() else {
                    return;
                };
                if !current {
                    if let Ok(ns) = main.ns_window() {
                        // The WebviewWindow owns this NSWindow on the main thread.
                        unsafe { connect_remember_frame(ns) };
                    }
                }
                let _ = main.set_fullscreen(!current);
            })
        }
        #[cfg(not(target_os = "macos"))]
        Action::Fullscreen => return false,
        Action::Maximize => match window.is_maximized() {
            Ok(true) => window.unmaximize(),
            Ok(false) => window.maximize(),
            Err(_) => return false,
        },
    }
    .is_ok()
}
