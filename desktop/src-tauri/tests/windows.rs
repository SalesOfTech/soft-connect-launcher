//! Native smoke test. Cocoa needs the event loop on the process main thread.
//! Only the local, CSP-restricted notice document is loaded. No IPC or account.
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{mpsc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tauri::{
    webview::PageLoadEvent, AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

#[allow(dead_code)]
#[path = "../src/banners.rs"]
mod banners;
#[allow(dead_code)]
#[path = "../src/frame.rs"]
mod frame;

struct Shell(Mutex<Session>);
struct Session {
    fresh: bool,
    pending: Vec<(u64, ())>,
}

impl Session {
    fn fresh(&self) -> bool {
        self.fresh
    }
}

fn activate_notice(_: u64) {
    eprintln!("Unexpected activation of a test notice");
    std::process::exit(1);
}

fn wait_for(description: &str, check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(12), "{description}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "macos")]
fn toggle_fullscreen(main: &WebviewWindow, entering: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};

    // This test toggles one main window serially. Unlike the Tao flag and
    // frame size, AppKit's did-enter/did-exit notifications mark completion.
    static FINISHED: AtomicBool = AtomicBool::new(false);
    extern "C" fn finished() {
        FINISHED.store(true, Ordering::Release);
    }
    extern "C" {
        fn connect_watch_fullscreen(
            window: *mut std::ffi::c_void,
            entering: bool,
            finished: extern "C" fn(),
        ) -> bool;
    }
    FINISHED.store(false, Ordering::Release);
    let (armed, ready) = mpsc::sync_channel(1);
    let window = main.clone();
    main.run_on_main_thread(move || {
        let watching = window.ns_window().is_ok_and(|ns| unsafe {
            connect_watch_fullscreen(ns, entering, finished)
        });
        let _ = armed.try_send(watching);
    })
    .unwrap();
    assert_eq!(ready.recv_timeout(Duration::from_secs(5)), Ok(true));
    assert!(frame::handle(main, frame::Action::Fullscreen));
    wait_for(
        if entering { "missing did-enter fullscreen" } else { "missing did-exit fullscreen" },
        || FINISHED.load(Ordering::Acquire),
    );
}

#[cfg(target_os = "macos")]
fn settled_size(main: &WebviewWindow, fullscreen: bool) -> tauri::PhysicalSize<u32> {
    // AppKit can still be resizing the frame after the decoration flag changes
    // or a fullscreen notification arrives. Compare two stable geometries.
    let start = Instant::now();
    let mut since = start;
    let mut last = None;
    loop {
        let outer = main.outer_size().unwrap();
        let inner = main.inner_size().unwrap();
        let scale = main.scale_factor().unwrap();
        let full = main.is_fullscreen().unwrap();
        let decorated = main.is_decorated().unwrap();
        let state = (outer, inner, scale, full, decorated);
        if last != Some(state) {
            eprintln!("window state (outer, inner, scale, fullscreen, decorated) = {state:?}");
            last = Some(state);
            since = Instant::now();
        } else if full == fullscreen && !decorated && since.elapsed() >= Duration::from_millis(400) {
            return outer;
        }
        assert!(start.elapsed() < Duration::from_secs(12), "unstable frame, expected fullscreen={fullscreen}, last={state:?}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn exercise(app: &AppHandle, main: &WebviewWindow) {
    use frame::{handle, Action};

    wait_for("main window did not appear", || main.is_visible().unwrap());
    assert!(main.is_decorated().unwrap());
    assert!(handle(main, Action::Ready));
    wait_for("native title bar remained", || {
        !main.is_decorated().unwrap()
    });
    #[cfg(windows)]
    let original = main.outer_size().unwrap();

    #[cfg(target_os = "macos")]
    {
        let menu = app.menu().expect("missing macOS menu");
        assert!(
            menu.items().unwrap().iter().any(|item| {
                item.as_submenu().is_some_and(|view| {
                    view.text().unwrap() == "View" && view.get("connect-fullscreen").is_some()
                })
            }),
            "missing fullscreen command in View"
        );
        assert!(!main.is_fullscreen().unwrap());
        let original = settled_size(main, false);
        toggle_fullscreen(main, true);
        wait_for("window did not enter fullscreen", || main.is_fullscreen().unwrap());
        let size = settled_size(main, true);
        assert!(size.width > original.width && size.height > original.height);
        assert!(handle(main, Action::Full));
        toggle_fullscreen(main, false);
        wait_for("fullscreen flag remained set after did-exit", || !main.is_fullscreen().unwrap());
        let restored = settled_size(main, false);
        assert_eq!(restored, original, "restored window size changed");
    }
    #[cfg(windows)]
    {
        assert!(!main.is_maximized().unwrap());
        assert!(handle(main, Action::Maximize));
        wait_for("window did not maximize", || {
            main.is_maximized().unwrap() && main.outer_size().unwrap().width > original.width
        });
        assert!(handle(main, Action::Maximized));
        assert!(handle(main, Action::Maximize));
        wait_for("window did not restore", || {
            !main.is_maximized().unwrap() && main.outer_size().unwrap() == original
        });
        main.set_focus().unwrap();
        let (focused, result) = mpsc::sync_channel(1);
        main.eval_with_callback(
            "(() => { const field = document.body.appendChild(document.createElement('input')); field.focus(); return document.activeElement === field ? 1 : 0 })()",
            move |value| { let _ = focused.try_send(value); },
        ).unwrap();
        assert_eq!(result.recv_timeout(Duration::from_secs(5)).unwrap(), "1");
        wait_for("focused WebView2 child blocked the preview", || {
            frame::foreground(main) == Some(true)
        });
        assert!(banners::preview(banners::Tone::Chime, 0));
        assert!(banners::show(app, 3, "SOFT.Connect", "Preview", banners::Tone::Chime, 0));
        assert_eq!(frame::foreground(main), Some(true), "banner stole focus");
        thread::sleep(Duration::from_millis(300));
        assert_eq!(frame::foreground(main), Some(true), "late focus change");
        banners::clear(app);
    }
    assert!(!main.is_decorated().unwrap());
    assert!(handle(main, Action::Hide));
    wait_for("main window did not hide", || !main.is_visible().unwrap());
    assert_eq!(frame::foreground(main), Some(false));

    assert!(banners::show(app, 1, "Team & <update>", "Test: \"OK\" 🎉", banners::Tone::Soft, 0));
    let notice = app.get_webview_window("notice-1").expect("missing banner");
    let (checked, result) = mpsc::sync_channel(1);
    notice.eval_with_callback(
        r#"(() => document.querySelector('small').textContent === 'Team & <update>' &&
         document.querySelector('strong').textContent === 'Test: "OK" 🎉' &&
         document.querySelectorAll('a').length === 2 && !document.querySelector('update') ? 1 : 0)()"#,
        move |value| { let _ = checked.try_send(value); },
    ).unwrap();
    assert_eq!(result.recv_timeout(Duration::from_secs(5)).unwrap(), "1");
    assert!(notice.is_visible().unwrap());
    assert!(!notice.is_decorated().unwrap());
    assert!(!main.is_visible().unwrap());
    #[cfg(target_os = "macos")]
    {
        thread::sleep(Duration::from_millis(400));
        assert!(notice.is_visible().unwrap(), "banner disappeared early");
        assert!(!notice.is_focused().unwrap(), "banner took keyboard focus");
        assert!(!main.is_visible().unwrap(), "banner reopened the workspace");
        assert_eq!(frame::foreground(main), Some(false));
    }
    banners::clear(app);
    wait_for("banner did not close", || {
        app.get_webview_window("notice-1").is_none()
    });

    // Keep key 2 pending so this rejection depends on session freshness.
    app.state::<Shell>().0.lock().unwrap().fresh = false;
    assert!(!banners::show(app, 2, "SOFT.Connect", "Preview", banners::Tone::Soft, 0));
    assert!(app.get_webview_window("notice-2").is_none());
}

fn main() {
    if std::env::var("CONNECT_NATIVE_WINDOW_TEST").as_deref() != Ok("1") {
        eprintln!("Native window test skipped (opt in with CONNECT_NATIVE_WINDOW_TEST=1)");
        return;
    }
    assert!(
        cfg!(any(windows, target_os = "macos")),
        "unsupported platform"
    );
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(90));
        eprintln!("Native window test timed out");
        std::process::exit(1);
    });
    // WebView2 creates its profile before the installer smoke test runs.
    // Keep every test window (including the banner) out of the staff profile.
    let mut context = tauri::generate_context!();
    context.config_mut().identifier = format!("tech.salesof.window-test-{}", std::process::id());
    let (done, outcome) = mpsc::channel();
    let app = tauri::Builder::default()
        .manage(Shell(Mutex::new(Session {
            fresh: true,
            pending: vec![(1, ()), (2, ()), (3, ())],
        })))
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            frame::setup_fullscreen(app.handle())?;
            let (loaded, ready) = mpsc::sync_channel(1);
            let main =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("notice.html".into()))
                    .inner_size(560., 360.)
                    .on_navigation(|url| {
                        url.path() == "/notice.html"
                            && matches!(
                                (url.scheme(), url.host_str()),
                                ("tauri", Some("localhost"))
                                    | ("http" | "https", Some("tauri.localhost"))
                            )
                    })
                    .on_page_load(move |_, event| {
                        if event.event() == PageLoadEvent::Finished
                            && event.url().path() == "/notice.html"
                        {
                            let _ = loaded.try_send(());
                        }
                    })
                    .build()?;
            let handle = app.handle().clone();
            thread::spawn(move || {
                let passed = catch_unwind(AssertUnwindSafe(|| {
                    ready
                        .recv_timeout(Duration::from_secs(15))
                        .expect("offline document did not load");
                    exercise(&handle, &main);
                }))
                .is_ok();
                let _ = done.send(passed);
                handle.exit(if passed { 0 } else { 1 });
            });
            Ok(())
        })
        .build(context)
        .expect("native application setup");
    let code = app.run_return(|_, _| {});
    assert_eq!(code, 0, "native application failed");
    assert_eq!(outcome.try_recv(), Ok(true), "native checks did not finish");
    println!("Native window, restore, hide and offline notice checks passed");
}
