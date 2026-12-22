//! The offline view has no IPC capabilities. It receives only display text,
//! with activation and dismissal resolved by the host using an opaque key.
use serde::Deserialize;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc, Mutex,
};
use std::time::{Duration, Instant};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

static BANNER: AtomicU64 = AtomicU64::new(0);
static PREVIEW: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Soft,
    Chime,
    Short,
}

pub fn preview(tone: Tone, volume: u8) -> bool {
    let Ok(mut last) = PREVIEW.lock() else {
        return false;
    };
    if last.is_some_and(|at| at.elapsed() < Duration::from_millis(250)) {
        return false;
    }
    *last = Some(Instant::now());
    play(tone, volume);
    true
}

fn destroy(app: &AppHandle, id: u64) {
    if id != 0 {
        if let Some(view) = app.get_webview_window(&format!("notice-{id}")) {
            let _ = view.destroy();
        }
    }
}

pub fn clear(app: &AppHandle) {
    destroy(app, BANNER.swap(0, Ordering::SeqCst));
}

fn dismiss(app: &AppHandle, key: u64) -> bool {
    let active = BANNER
        .compare_exchange(key, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();
    // The view may have been built after clear() retired its key.
    destroy(app, key);
    active
}

fn current(app: &AppHandle, key: u64) -> bool {
    BANNER.load(Ordering::SeqCst) == key
        && app
            .state::<crate::Shell>()
            .0
            .lock()
            .is_ok_and(|s| s.fresh() && s.pending.iter().any(|(id, _)| *id == key))
}

// Tao only honors focused(false) during creation. A later show() on a hidden
// window calls SW_SHOW, which can take focus even with WS_EX_NOACTIVATE.
#[cfg(windows)]
fn reveal(view: &tauri::WebviewWindow, key: u64) -> Result<(), &'static str> {
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: *mut std::ffi::c_void, command: i32) -> i32;
    }
    const SW_SHOWNOACTIVATE: i32 = 4;
    let banner = view.clone();
    view.run_on_main_thread(move || {
        if current(banner.app_handle(), key) {
            if let Ok(hwnd) = banner.hwnd() {
                // The result is the *previous* visibility. The delivery
                // worker checks actual visibility after this UI operation.
                unsafe { ShowWindow(hwnd.0, SW_SHOWNOACTIVATE) };
            }
        }
    })
    .map_err(|_| "show")
}

#[cfg(target_os = "macos")]
fn reveal(view: &tauri::WebviewWindow, key: u64) -> Result<(), &'static str> {
    extern "C" {
        fn connect_reveal_banner(window: *mut std::ffi::c_void);
    }
    let banner = view.clone();
    view.run_on_main_thread(move || {
        if let Ok(window) = banner.ns_window() {
            if current(banner.app_handle(), key) {
                // The WebviewWindow owns this NSWindow throughout the UI callback.
                unsafe { connect_reveal_banner(window) };
            }
        }
    })
    .map_err(|_| "show")
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reveal(view: &tauri::WebviewWindow, _key: u64) -> Result<(), &'static str> {
    view.show().map_err(|_| "show")
}

// Called on the delivery worker, never on the event loop. Building a hidden
// WebView is not proof that its local document loaded or the window appeared.
pub fn show(app: &AppHandle, key: u64, title: &str, message: &str, tone: Tone, volume: u8) -> bool {
    let Some(main) = app.get_webview_window("main") else {
        return false;
    };
    let Some(monitor) = main
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| main.primary_monitor().ok().flatten())
    else {
        return false;
    };
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let expanded = title != "SOFT.Connect" || message.chars().count() > 42;
    let (width, height) = if expanded { (384., 108.) } else { (326., 84.) };
    let x = (f64::from(area.position.x) + f64::from(area.size.width)) / scale - width - 16.;
    let y = if cfg!(target_os = "macos") {
        f64::from(area.position.y) / scale + 16.
    } else {
        (f64::from(area.position.y) + f64::from(area.size.height)) / scale - height - 16.
    };
    let previous = {
        let state = app.state::<crate::Shell>();
        let Ok(s) = state.0.lock() else {
            return false;
        };
        if !s.fresh() || !s.pending.iter().any(|(id, _)| *id == key) {
            return false;
        }
        BANNER.swap(key, Ordering::SeqCst)
    };
    destroy(app, previous);
    let (ready, loaded) = mpsc::sync_channel(1);
    let handle = app.clone();
    let view = WebviewWindowBuilder::new(
        app,
        format!("notice-{key}"),
        WebviewUrl::App("notice.html".into()),
    )
    .title("SOFT.Connect")
    .inner_size(width, height)
    .position(x, y)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .visible(false)
    .focused(false)
    .focusable(false)
    .on_new_window(|_, _| NewWindowResponse::Deny)
    .on_navigation(move |url| {
        let local = matches!(
            (url.scheme(), url.host_str()),
            ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
        );
        if !local {
            return false;
        }
        match url.path() {
            "/notice.html" => true,
            "/open" | "/dismiss" => {
                let app = handle.clone();
                let open = url.path() == "/open";
                std::thread::spawn(move || {
                    if dismiss(&app, key) && open {
                        crate::activate_notice(key);
                    }
                });
                false
            }
            _ => false,
        }
    })
    .on_page_load(move |_, event| {
        if event.event() == PageLoadEvent::Finished && event.url().path() == "/notice.html" {
            let _ = ready.try_send(());
        }
    })
    .build();
    let Ok(view) = view else {
        dismiss(app, key);
        return false;
    };
    let (painted, text_ready) = mpsc::sync_channel(1);
    // Both strings are JSON literals and assigned as plain text in the local
    // document. Do not put them in the URL, native window title or attributes.
    let title = serde_json::Value::String(title.into());
    let body = serde_json::Value::String(message.into());
    let script = format!(
        "(() => {{ const heading = document.querySelector('small'), label = document.querySelector('strong'); \
         if (!heading || !label) return 0; document.body.classList.toggle('expanded', {expanded}); \
         heading.textContent = {title}; label.textContent = {body}; \
         return heading.offsetWidth > 0 && label.offsetWidth > 0 ? 1 : 0; }})()"
    );
    let display = || -> Result<(), &'static str> {
        loaded
            .recv_timeout(Duration::from_secs(15))
            .map_err(|_| "load")?;
        if !current(app, key) {
            return Err("retired");
        }
        view.eval_with_callback(script, move |result| {
            let _ = painted.try_send(result == "1");
        })
        .map_err(|_| "evaluate")?;
        if text_ready.recv_timeout(Duration::from_secs(5)) != Ok(true) {
            return Err("layout");
        }
        if !current(app, key) {
            return Err("retired");
        }
        reveal(&view, key)?;
        // ShowWindow can be queued on the UI thread after show() returns.
        let start = Instant::now();
        while !view.is_visible().map_err(|_| "visibility")? {
            if start.elapsed() >= Duration::from_secs(1) || !current(app, key) {
                return Err("visibility");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !current(app, key) {
            return Err("retired");
        }
        Ok(())
    };
    if let Err(_stage) = display() {
        #[cfg(test)]
        eprintln!("Banner display failed at {_stage}");
        dismiss(app, key);
        return false;
    }
    play(tone, volume);
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(7));
        dismiss(&handle, key);
    });
    true
}

// Short, local PCM tones. No audio files, microphone, system volume changes
// or network access. The envelope begins and ends quietly to avoid clicks.
fn wave(tone: Tone, volume: u8) -> Vec<u8> {
    let hz = 22050u32;
    let (a, b, ms) = match tone {
        Tone::Soft => (554., 659., 360),
        Tone::Chime => (784., 1046., 480),
        Tone::Short => (880., 0., 160),
    };
    let frames = hz * ms / 1000;
    let mut wav = Vec::with_capacity(44 + frames as usize * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + 2 * frames).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(hz.to_le_bytes());
    wav.extend((hz * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((2 * frames).to_le_bytes());
    for i in 0..frames {
        let t = f64::from(i) / f64::from(hz);
        let note = |pitch: f64, start: f64| {
            let dt = (t - start).max(0.);
            (dt * std::f64::consts::TAU * pitch).sin() * (dt * 160.).min(1.) * (-15. * dt).exp()
        };
        let level = (note(a, 0.) + note(b, 0.11)) * f64::from(volume.min(100)) * 174.;
        wav.extend(((level * (f64::from(frames - i) / 260.).min(1.)) as i16).to_le_bytes());
    }
    wav
}

fn play(tone: Tone, volume: u8) {
    if volume == 0 {
        return;
    }
    std::thread::spawn(move || {
        let bytes = wave(tone, volume);
        #[cfg(windows)]
        unsafe {
            #[link(name = "winmm")]
            extern "system" {
                fn PlaySoundW(data: *const u8, module: usize, flags: u32) -> i32;
            }
            // SND_MEMORY | SND_NODEFAULT | SND_NOSTOP. Synchronous on this worker.
            PlaySoundW(bytes.as_ptr(), 0, 0x0004 | 0x0002 | 0x0010);
        }
        #[cfg(target_os = "macos")]
        unsafe {
            extern "C" {
                fn connect_play_tone(data: *const u8, size: usize);
            }
            connect_play_tone(bytes.as_ptr(), bytes.len());
        }
        drop(bytes);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_format_and_volume() {
        for tone in [Tone::Soft, Tone::Chime, Tone::Short] {
            let silent = wave(tone, 0);
            let audio = wave(tone, 80);
            assert!(silent[44..].iter().all(|v| *v == 0));
            assert_ne!(audio, silent);
            assert_eq!(
                u32::from_le_bytes(audio[40..44].try_into().unwrap()) as usize,
                audio.len() - 44
            );
        }
    }
}
