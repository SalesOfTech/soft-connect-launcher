#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(any(windows, test))]
mod badge;
mod banners;
mod downloads;
mod frame;
mod launch;
mod notices;
mod offer;
mod pointers;
mod resources;
mod shortcuts;
#[cfg(target_os = "macos")]
mod startup;
mod updates;

use serde::Deserialize;
use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    utils::config::BackgroundThrottlingPolicy,
    webview::{NewWindowResponse, PageLoadEvent},
    AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry,
};
use updates::{UpdateState, Updates};
use url::Url;

static APP: OnceLock<AppHandle> = OnceLock::new();
const HOME: &str = "https://connect.salesof.tech/";
const FRESH: Duration = Duration::from_secs(35);

fn trusted(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some("connect.salesof.tech" | "connect.salesoftech.com")
        )
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn label(lang: &str, key: &str) -> &'static str {
    static STRINGS: OnceLock<serde_json::Value> = OnceLock::new();
    let data = STRINGS
        .get_or_init(|| serde_json::from_str(include_str!("strings.json")).expect("tray labels"));
    data[lang][key]
        .as_str()
        .or_else(|| data["en"][key].as_str())
        .unwrap_or("Connect")
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum CallKind {
    Direct,
    StaffInvitation,
}

// Never store presentation text in the activation queue. The receiver resolves
// the original opaque ID against its current session when the user clicks.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticePreview {
    title: String,
    body: String,
}

fn display_line(text: &str, limit: usize) -> bool {
    if text.len() > limit * 4 || text.trim().is_empty() || text.chars().count() > limit {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    // Match the ASCII word boundary in bridge.js. "Profile:" and "Metadata:"
    // are ordinary words, while "(file:...)" still starts a scheme.
    !lower.contains("://")
        && !lower.contains("www.")
        && !["mailto:", "javascript:", "data:", "file:", "softconnect:"]
            .iter()
            .any(|token| {
                lower.match_indices(*token).any(|(i, _)| {
                    i == 0 || !matches!(lower.as_bytes()[i - 1], b'a'..=b'z' | b'0'..=b'9' | b'_')
                })
            })
        && !text.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                        | '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                )
        })
}

fn notice_text<'a>(
    lang: &str,
    target: Target,
    preview: Option<&'a NoticePreview>,
    example: bool,
) -> (&'a str, &'a str) {
    if target == Target::Preview && example {
        return (label(lang, "exampleTitle"), label(lang, "exampleBody"));
    }
    if let (Target::Inbox(_), Some(message)) = (target, preview) {
        if display_line(&message.title, 90) && display_line(&message.body, 180) {
            return (&message.title, &message.body);
        }
    }
    let key = match target {
        Target::Preview => "preview",
        Target::Call(..) => "call",
        Target::Inbox(_) => "message",
    };
    ("SOFT.Connect", label(lang, key))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Signal {
    Status {
        staff: bool,
        blocked: bool,
        unread: u32,
        lang: String,
        agent: String,
    },
    Permission {
        enabled: bool,
        request: bool,
        #[serde(default)]
        custom: bool,
        generation: u32,
    },
    Notice {
        id: u32,
        preview: Option<NoticePreview>,
    },
    Ring {
        id: u32,
        kind: CallKind,
    },
    Clear,
    Frame {
        action: frame::Action,
    },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    Inbox(u32),
    Call(u32, CallKind),
    Preview,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Delivery {
    System,
    Connect,
}

impl Delivery {
    fn permits(self, target: Target, banner: bool) -> bool {
        // Calls always go through the separate OS permission check. Older
        // pages requested system permission before selecting a custom banner.
        match target {
            Target::Call(..) => !banner,
            Target::Inbox(_) => banner || self == Self::System,
            Target::Preview => banner == (self == Self::Connect),
        }
    }
}

struct Session {
    staff: bool,
    blocked: bool,
    last: Option<Instant>,
    lang: &'static str,
    agent: Option<reqwest::header::HeaderValue>,
    delivery: Option<Delivery>,
    generation: u32,
    epoch: u64,
    next: u64,
    pending: VecDeque<(u64, Target)>,
    last_notice: Option<Instant>,
    last_preview: Option<Instant>,
    badge: u32,
    ring_at: Option<Instant>,
    navigation: Option<launch::PendingNavigation>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            staff: false,
            blocked: true,
            last: None,
            lang: "ru",
            agent: None,
            delivery: None,
            generation: 0,
            epoch: 0,
            next: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64,
            pending: VecDeque::new(),
            last_notice: None,
            last_preview: None,
            badge: 0,
            ring_at: None,
            navigation: None,
        }
    }
}

impl Session {
    fn fresh(&self) -> bool {
        self.staff && self.last.is_some_and(|stamp| stamp.elapsed() <= FRESH)
    }
    fn leave_staff(&mut self) {
        // A cold-start destination may wait through the initial login screen.
        // Never carry an authenticated user's command into the next session.
        if self.staff {
            self.navigation = None;
        }
        self.staff = false;
        self.clear();
    }
    fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.delivery = None;
        self.pending.clear();
        self.ring_at = None;
        self.last_notice = None;
    }
    fn clear_ring(&mut self) {
        self.ring_at = None;
        self.pending
            .retain(|(_, target)| !matches!(target, Target::Call(..)));
    }
    fn reserve(&mut self, target: Target, banner: bool) -> Option<u64> {
        if !self.delivery?.permits(target, banner)
            || !self.fresh()
            || (target != Target::Preview && self.pending.iter().any(|(_, t)| *t == target))
        {
            return None;
        }
        match target {
            Target::Inbox(0) | Target::Call(0, _) => return None,
            Target::Preview => {
                // A dismissed preview has no inbox record or open callback.
                // Retire its handle and keep the real delivery budget separate.
                if self
                    .last_preview
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
                {
                    return None;
                }
                self.last_preview = Some(Instant::now());
                self.pending.retain(|(_, t)| *t != Target::Preview);
            }
            Target::Inbox(_) => {
                if self
                    .last_notice
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
                {
                    return None;
                }
                self.last_notice = Some(Instant::now());
            }
            Target::Call(..) => {
                self.clear_ring();
                self.ring_at = Some(Instant::now());
            }
        }
        self.next = self.next.wrapping_add(1);
        self.pending.push_back((self.next, target));
        if self.pending.len() > 128 {
            self.pending.pop_front();
        }
        Some(self.next)
    }
    fn take(&mut self, key: u64) -> Option<Target> {
        if self.delivery.is_none() || !self.staff {
            return None;
        }
        let at = self.pending.iter().position(|(id, _)| *id == key)?;
        self.pending.remove(at).map(|(_, target)| target)
    }
}

#[derive(Default)]
struct Shell(Mutex<Session>);

fn can_update(app: &AppHandle) -> bool {
    !app.state::<downloads::Downloads>().active()
        && app
            .state::<Shell>()
            .0
            .lock()
            .is_ok_and(|s| s.fresh() && !s.blocked && s.agent.is_some())
}

// SessionFingerprintSubscriber binds the session to the WebView's exact
// User-Agent. Without it a native request invalidates the signed-in session.
fn webview_agent(value: &str) -> Option<reqwest::header::HeaderValue> {
    if value.trim().is_empty() || value.len() > 1024 || !value.is_ascii() {
        return None;
    }
    reqwest::header::HeaderValue::from_str(value).ok()
}

fn foreground(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn badge(window: &WebviewWindow, unread: u32) {
    if let Some(tray) = window.app_handle().tray_by_id("connect") {
        let text = if unread == 0 {
            "SOFT.Connect".to_owned()
        } else {
            format!("SOFT.Connect ({unread})")
        };
        let _ = tray.set_tooltip(Some(text));
    }
    #[cfg(target_os = "macos")]
    let _ = window.set_badge_count((unread > 0).then_some(i64::from(unread)));
    #[cfg(windows)]
    {
        let icon = (unread > 0)
            .then(|| tauri::image::Image::new_owned(badge::draw(unread), badge::SIZE, badge::SIZE));
        let _ = window.set_overlay_icon(icon);
    }
}

fn section(value: &str) -> Option<&'static str> {
    match value {
        "chats" => Some("chats"),
        "voice" => Some("voice"),
        "tickets" => Some("tickets"),
        "tasks" => Some("tasks"),
        _ => None,
    }
}

fn section_args(args: &[String]) -> Option<&'static str> {
    let [_, arg] = args else { return None };
    section(arg.strip_prefix("--connect-section=")?)
}

fn open_section(value: &str) {
    let Some(app) = APP.get() else { return };
    let Some(name) = section(value) else { return };
    launch::open_section(app, name);
}

fn activate_notice(key: u64) {
    activate(key, None);
}

fn call_action(key: u64, accept: bool) {
    activate(key, Some(if accept { "accept" } else { "decline" }));
}

fn activate(key: u64, action: Option<&str>) {
    let Some(app) = APP.get() else { return };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let target = app.state::<Shell>().0.lock().ok().and_then(|mut s| {
        let item = s.take(key)?;
        if action.is_some()
            && (!matches!(item, Target::Call(..))
                || !s
                    .ring_at
                    .is_some_and(|start| start.elapsed() < Duration::from_secs(60)))
        {
            return None;
        }
        Some(item)
    });
    let Some(target) = target else { return };
    foreground(app);
    if !window.url().is_ok_and(|url| trusted(&url)) {
        return;
    }
    // Numeric ids are opaque to the OS. The SPA always resolves live access
    // or the exact outstanding invitation again before it navigates.
    let (event, detail) = match target {
        Target::Preview => return,
        Target::Inbox(id) => ("connect:desktop-open", serde_json::json!({"id":id})),
        Target::Call(id, kind) => (
            "connect:incoming",
            serde_json::json!({"id":id,"action":action,"kind":if kind==CallKind::Direct {"direct"} else {"staff-invitation"}}),
        ),
    };
    let _ = window.eval(format!(
        "window.dispatchEvent(new CustomEvent('{event}',{{detail:{detail}}}))"
    ));
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Feature {
    Download {
        action: downloads::Action,
    },
    Startup {
        enabled: Option<bool>,
    },
    Resources,
    #[cfg(windows)]
    #[serde(rename = "notification-settings")]
    NotificationSettings {},
    Pointers {
        overlay: pointers::Overlay,
    },
    Sound {
        tone: banners::Tone,
        volume: u8,
    },
    #[serde(rename = "preview-notice")]
    PreviewNotice {
        custom: bool,
        tone: banners::Tone,
        volume: u8,
        #[serde(default)]
        example: bool,
    },
    Banner {
        id: u32,
        tone: banners::Tone,
        volume: u8,
        preview: Option<NoticePreview>,
    },
}

// No command strings, file reads, external destinations or generic OS plugins.
// The main window capability and the native session are checked independently.
#[tauri::command]
async fn desktop_feature(window: WebviewWindow, request: Feature) -> Option<serde_json::Value> {
    if window.label() != "main"
        || !window.url().is_ok_and(|url| trusted(&url))
        || !window.state::<Shell>().0.lock().is_ok_and(|s| s.fresh())
    {
        return None;
    }
    let app = window.app_handle();
    let ok = |value| Some(serde_json::Value::Bool(value));
    match request {
        Feature::Download { action } => downloads::handle(window, action).await,
        Feature::Startup { enabled } => {
            if enabled.is_some() && frame::foreground(&window) != Some(true) {
                return None;
            }
            launch::autostart(app, enabled)
                .ok()
                .map(serde_json::Value::Bool)
        }
        Feature::Resources if window.is_visible().unwrap_or(false) => {
            tauri::async_runtime::spawn_blocking(resources::snapshot)
                .await
                .ok()?
                .ok()
        }
        #[cfg(windows)]
        Feature::NotificationSettings {} if frame::foreground(&window) == Some(true) => {
            ok(tauri_plugin_opener::open_url("ms-settings:notifications", None::<&str>).is_ok())
        }
        Feature::Pointers { overlay } => ok(pointers::handle(&window, overlay)),
        Feature::Sound { tone, volume }
            if volume <= 100 && frame::foreground(&window) == Some(true) =>
        {
            ok(banners::preview(tone, volume))
        }
        Feature::Banner {
            id,
            tone,
            volume,
            preview,
        } if volume <= 100 => {
            ok(deliver(&window, Target::Inbox(id), Some((tone, volume)), preview, false).await)
        }
        Feature::PreviewNotice {
            custom,
            tone,
            volume,
            example,
        } if volume <= 100 => {
            ok(deliver(&window, Target::Preview, custom.then_some((tone, volume)), None, example).await)
        }
        _ => None,
    }
}

#[tauri::command]
async fn desktop_signal(window: WebviewWindow, signal: Signal) -> Result<bool, String> {
    let Ok(page) = window.url() else {
        return Ok(false);
    };
    if window.label() != "main" || !trusted(&page) {
        return Ok(false);
    }
    let app = window.app_handle();
    let shell = app.state::<Shell>();
    Ok(match signal {
        Signal::Frame { action } => {
            #[cfg(target_os = "macos")]
            if matches!(&action, frame::Action::Ready) {
                app.state::<startup::Startup>().document();
            }
            frame::handle(&window, action)
        }
        Signal::Status {
            staff,
            blocked,
            unread,
            lang,
            agent,
        } => {
            #[cfg(target_os = "macos")]
            app.state::<startup::Startup>().ready();
            #[cfg(all(target_os = "macos", debug_assertions))]
            if !staff && std::env::var_os("CONNECT_STARTUP_PROBE").is_some() {
                // The disposable macOS runner starts with no account. A real
                // heartbeat proves the hosted SPA mounted inside its WKWebView.
                eprintln!("CONNECT_STARTUP_PROBE_READY");
            }
            let count = if staff { unread } else { 0 };
            let (changed, badge_changed, staff_ready) = {
                let Ok(mut s) = shell.0.lock() else {
                    return Ok(false);
                };
                let staff_ready = staff && !s.staff;
                if !staff {
                    s.leave_staff();
                }
                s.staff = staff;
                s.agent = if staff { webview_agent(&agent) } else { None };
                s.blocked = blocked;
                s.last = Some(Instant::now());
                let language = match lang.as_str() {
                    "ru" => "ru",
                    "cs" => "cs",
                    _ => "en",
                };
                let changed = language != s.lang;
                s.lang = language;
                let badge_changed = s.badge != count;
                s.badge = count;
                (changed, badge_changed, staff_ready)
            };
            if staff_ready {
                launch::staff_ready(app, &page);
            }
            if !staff {
                app.state::<downloads::Downloads>().clear();
                pointers::clear(app);
                banners::clear(app);
                notices::clear_call();
            } else {
                app.state::<downloads::Downloads>().expire();
            }
            let updater = app.state::<Updates>();
            if changed {
                update_menu(app, updater.state());
                shortcuts::init(app);
            }
            if badge_changed {
                badge(&window, count);
            }
            if staff {
                launch::dispatch(&window);
                updater.check_if_due(app);
                offer::if_ready(app);
            }
            true
        }
        Signal::Permission {
            enabled,
            request,
            custom,
            generation,
        } => {
            let epoch = {
                let Ok(mut s) = shell.0.lock() else {
                    return Ok(false);
                };
                if generation <= s.generation {
                    return Ok(false);
                }
                s.generation = generation;
                s.clear();
                if enabled && !s.fresh() {
                    return Ok(false);
                }
                s.epoch
            };
            notices::clear_call();
            banners::clear(app);
            if !enabled {
                return Ok(true);
            }
            let delivery = if custom {
                // A Connect banner is our own local window. Never ask the OS
                // for toast access when the user chose that delivery mode.
                Ok(Delivery::Connect)
            } else {
                tauri::async_runtime::spawn_blocking(move || notices::permission(request))
                    .await
                    .unwrap_or_else(|_| Err("unavailable".into()))
                    .map(|_| Delivery::System)
            };
            let Ok(mut s) = shell.0.lock() else {
                return Ok(false);
            };
            if s.epoch != epoch || !s.fresh() {
                return Ok(false);
            }
            s.delivery = Some(delivery?);
            true
        }
        Signal::Clear => {
            if let Ok(mut s) = shell.0.lock() {
                s.clear_ring()
            }
            notices::clear_call();
            true
        }
        Signal::Notice { id, preview } => deliver(&window, Target::Inbox(id), None, preview, false).await,
        Signal::Ring { id, kind } => deliver(&window, Target::Call(id, kind), None, None, false).await,
    })
}

async fn deliver(
    window: &WebviewWindow,
    target: Target,
    banner: Option<(banners::Tone, u8)>,
    preview: Option<NoticePreview>,
    example: bool,
) -> bool {
    if frame::foreground(window) != Some(target == Target::Preview) {
        return false;
    }
    let app = window.app_handle().clone();
    let call = matches!(target, Target::Call(..));
    let (key, lang) = {
        let shell = app.state::<Shell>();
        let Ok(mut s) = shell.0.lock() else {
            return false;
        };
        let Some(key) = s.reserve(target, banner.is_some()) else {
            return false;
        };
        (key, s.lang)
    };
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Shell>();
        if !state
            .0
            .lock()
            .is_ok_and(|s| s.pending.contains(&(key, target)))
        {
            return false;
        }
        let (title, text) = notice_text(lang, target, preview.as_ref(), example);
        let ok = match banner {
            Some((tone, volume)) => banners::show(&app, key, title, text, tone, volume),
            // Both native platforms check current OS permission before showing
            // a toast, including a call while Connect banners are enabled.
            None => notices::show(
                &app,
                key,
                call,
                title,
                text,
                label(lang, "accept"),
                label(lang, "decline"),
            ),
        };
        let cleared = {
            let Ok(mut s) = state.0.lock() else {
                return false;
            };
            if !ok {
                s.pending.retain(|(n, _)| *n != key)
            }
            call && !s.pending.iter().any(|(_, t)| matches!(t, Target::Call(..)))
        };
        if cleared {
            notices::clear_call()
        }
        ok
    })
    .await
    .unwrap_or(false)
}

struct TrayItems {
    show: MenuItem<Wry>,
    sections: [MenuItem<Wry>; 4],
    update: MenuItem<Wry>,
    retry: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

fn update_menu(app: &AppHandle, state: UpdateState) {
    let Some(tray) = app.try_state::<TrayItems>() else {
        return;
    };
    let lang = app.state::<Shell>().0.lock().map_or("ru", |s| s.lang);
    let status = match state {
        UpdateState::Disabled => "disabled",
        UpdateState::Idle => "check",
        UpdateState::Checking => "checking",
        UpdateState::Downloading => "download",
        UpdateState::Current => "current",
        UpdateState::Ready => "ready",
        UpdateState::Blocked => "blocked",
        UpdateState::Installing => "install",
        UpdateState::Failed => "error",
    };
    let _ = tray.update.set_text(label(lang, status));
    let _ = tray.update.set_enabled(!matches!(
        state,
        UpdateState::Disabled
            | UpdateState::Checking
            | UpdateState::Downloading
            | UpdateState::Installing
    ));
    for link in &tray.sections {
        let _ = link.set_text(label(lang, link.id().as_ref()));
    }
    let _ = tray.show.set_text(label(lang, "show"));
    let _ = tray.retry.set_text(label(lang, "retry"));
    let _ = tray.quit.set_text(label(lang, "quit"));
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str| MenuItem::with_id(app, id, label("ru", id), true, None::<&str>);
    let items = TrayItems {
        show: item("show")?,
        sections: [
            item("chats")?,
            item("voice")?,
            item("tickets")?,
            item("tasks")?,
        ],
        retry: item("retry")?,
        update: item("check")?,
        quit: item("quit")?,
    };
    let menu = Menu::with_items(
        app,
        &[
            &items.show,
            &items.sections[0],
            &items.sections[1],
            &items.sections[2],
            &items.sections[3],
            &items.retry,
            &items.update,
            &items.quit,
        ],
    )?;
    app.manage(items);
    update_menu(app, app.state::<Updates>().state());
    TrayIconBuilder::with_id("connect")
        .icon(
            app.default_window_icon()
                .expect("bundled Connect icon")
                .clone(),
        )
        .tooltip("SOFT.Connect")
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                foreground(tray.app_handle());
            }
        })
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => foreground(app),
            id if section(id).is_some() => open_section(id),
            "check" => app.state::<Updates>().on_tray_click(app),
            "quit" | "retry" => {
                let blocked = app
                    .state::<Shell>()
                    .0
                    .lock()
                    .is_ok_and(|s| s.last.is_some() && s.blocked);
                if blocked {
                    foreground(app);
                    update_menu(app, UpdateState::Blocked);
                } else if event.id.as_ref() == "quit" {
                    notices::clear_call();
                    app.exit(0);
                } else if let Some(window) = app.get_webview_window("main") {
                    foreground(app);
                    #[cfg(target_os = "macos")]
                    startup::reconnect(&window);
                    #[cfg(not(target_os = "macos"))]
                    let _ = window.reload();
                }
            }
            _ => (),
        })
        .build(app)?;
    Ok(())
}

fn main() {
    shortcuts::prepare();
    notices::init();
    let app = launch::install(tauri::Builder::default().plugin(
        tauri_plugin_single_instance::init(|app, args, _| {
            if !launch::from_args(app, &args) {
                foreground(app)
            }
        }),
    ))
    .manage(Shell::default())
    .manage(downloads::Downloads::default())
    .manage(Updates::new(can_update, update_menu))
    .invoke_handler(tauri::generate_handler![desktop_signal, desktop_feature])
    .setup(|app| {
        let _ = APP.set(app.handle().clone());
        launch::setup(app.handle());
        #[cfg(target_os = "macos")]
        frame::setup_fullscreen(app.handle())?;
        if updates::enabled() {
            app.handle().plugin(
                tauri_plugin_updater::Builder::new()
                    .pubkey(include_str!("../updater.pub").trim())
                    .build(),
            )?;
        }
        shortcuts::init(app.handle());
        setup_tray(app.handle())?;
        let home = launch::initial_home(app.handle());
        #[cfg(target_os = "macos")]
        app.manage(startup::Startup::new(home));
        let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(home.parse()?));
        // Keep WebView2's HTML5 file drop events available to the hosted composers.
        #[cfg(target_os = "windows")]
        let builder = builder.disable_drag_drop_handler();
        let window = builder
            .title("SOFT.Connect")
            .inner_size(1280.0, 820.0)
            .min_inner_size(720.0, 500.0)
            .initialization_script(
                include_str!("bridge.js")
                    .replace("__CONNECT_VERSION__", env!("CARGO_PKG_VERSION"))
                    .replace("__CONNECT_PLATFORM__", updates::platform().unwrap_or(""))
                    .replace("__CONNECT_OS__", std::env::consts::OS),
            )
            .initialization_script(frame::script())
            .background_throttling(BackgroundThrottlingPolicy::Disabled)
            .on_navigation(trusted)
            .on_new_window(|url, _| {
                if matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
                {
                    let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
                }
                NewWindowResponse::Deny
            })
            .on_page_load(|view, payload| {
                #[cfg(target_os = "macos")]
                if trusted(payload.url()) {
                    let startup = view.state::<startup::Startup>();
                    if payload.event() == PageLoadEvent::Started {
                        startup.loading();
                    } else if payload.event() == PageLoadEvent::Finished {
                        startup.document();
                    }
                }
                if payload.event() == PageLoadEvent::Started {
                    if let Ok(mut s) = view.state::<Shell>().0.lock() {
                        s.leave_staff();
                        s.agent = None;
                        s.last = None;
                        s.generation = 0;
                    }
                    notices::clear_call();
                    view.state::<downloads::Downloads>().clear();
                    pointers::clear(view.app_handle());
                    banners::clear(view.app_handle());
                }
            })
            .build()?;
        let win = window.clone();
        window.on_window_event(move |event| {
            #[cfg(target_os = "macos")]
            if matches!(event, WindowEvent::Focused(true)) {
                let window = win.clone();
                let _ = win.run_on_main_thread(move || startup::prompt_if_needed(&window));
            }
            if matches!(event, WindowEvent::Destroyed) {
                win.state::<downloads::Downloads>().clear();
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = win.hide();
            }
        });
        #[cfg(target_os = "macos")]
        startup::watch(app.handle());
        Ok(())
    })
    .build(tauri::generate_context!())
    .expect("SOFT.Connect desktop startup failed");
    app.run(|app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            app.state::<downloads::Downloads>().clear();
        }
        #[cfg(target_os = "macos")]
        if matches!(event, tauri::RunEvent::Reopen { .. }) {
            foreground(app);
        }
        if let tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            if app
                .state::<Shell>()
                .0
                .lock()
                .is_ok_and(|s| s.last.is_some() && s.blocked)
            {
                api.prevent_exit();
                foreground(app);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feature_payloads_are_closed() {
        #[cfg(windows)]
        assert!(serde_json::from_str::<Feature>(r#"{"type":"notification-settings"}"#).is_ok());
        for raw in [
            r#"{"type":"notification-settings","url":"https://external.invalid"}"#,
            r#"{"type":"notification-settings","args":[]}"#,
            r#"{"type":"startup","enabled":true,"args":["/unknown"]}"#,
            r#"{"type":"sound","tone":"file","volume":50}"#,
            r#"{"type":"banner","id":5,"tone":"soft","volume":50,"url":"https://external.invalid"}"#,
            r#"{"type":"banner","id":5,"tone":"soft","volume":50,"preview":{"title":"Hi","body":"Test","action":"run"}}"#,
            r#"{"type":"preview-notice","custom":true,"tone":"soft","volume":50,"preview":{"title":"Hi","body":"Test"}}"#,
            r#"{"type":"shell","command":"untrusted"}"#,
        ] {
            assert!(serde_json::from_str::<Feature>(raw).is_err());
        }
    }

    #[test]
    fn inbox_text_is_optional_and_cannot_override_a_call_or_test() {
        assert!(serde_json::from_str::<Signal>(r#"{"type":"notice","id":1}"#).is_ok());
        assert!(serde_json::from_str::<Feature>(r#"{"type":"banner","id":1,"tone":"soft","volume":50}"#).is_ok());
        let Signal::Notice { preview, .. } = serde_json::from_str::<Signal>(
            r#"{"type":"notice","id":1,"preview":{"title":"Test","body":"Hello 🎈"}}"#,
        ).unwrap() else { panic!("wrong target") };
        let text = preview.as_ref();
        assert_eq!(notice_text("en", Target::Inbox(1), text, false), ("Test", "Hello 🎈"));
        assert_eq!(notice_text("en", Target::Inbox(1), None, false).1, label("en", "message"));
        assert_eq!(notice_text("en", Target::Call(1, CallKind::Direct), text, true).1, label("en", "call"));
        for lang in ["ru", "en", "cs"] {
            assert_eq!(notice_text(lang, Target::Preview, text, false).1, label(lang, "preview"));
            let (title, body) = notice_text(lang, Target::Preview, text, true);
            assert!(title.contains("#123") && !body.is_empty() && body != "Hello 🎈");
        }
        assert!(display_line(&"🎈".repeat(90), 90));
        assert!(display_line("Profile: update Metadata: ready", 180));
        for body in [
            "\n", "A\u{202e}B", "a\0b", "https://example.invalid", "SOFTCONNECT://open/home",
            "text (File:local)", "Data:text/plain,x", "Profile: file:local", "MailTo:me",
        ] {
            assert!(!display_line(body, 180));
        }
        let long = NoticePreview { title: "Test".into(), body: "🎈".repeat(181) };
        assert_eq!(notice_text("en", Target::Inbox(1), Some(&long), false).1, label("en", "message"));
    }

    #[test]
    fn shortcuts_accept_only_fixed_sections() {
        for name in ["chats", "voice", "tickets", "tasks"] {
            assert_eq!(
                section_args(&["connect".into(), format!("--connect-section={name}")]),
                Some(name)
            );
        }
        for args in [
            vec!["connect", "--connect-section=tasks/1"],
            vec!["connect", "--connect-section=voice", "--install"],
            vec!["connect", "https://connect.salesof.tech/"],
        ] {
            assert!(
                section_args(&args.into_iter().map(String::from).collect::<Vec<_>>()).is_none()
            );
        }
        assert!(serde_json::from_str::<Signal>(r#"{"type":"frame","action":"quit"}"#).is_err());
        assert!(serde_json::from_str::<Signal>(r#"{"type":"frame","action":"drag"}"#).is_ok());
    }
    #[test]
    fn updater_requires_the_webview_fingerprint() {
        let value = "Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15";
        assert_eq!(webview_agent(value).unwrap(), value);
        for invalid in ["", "  ", "user\r\nX-Header: extra", &"a".repeat(1025)] {
            assert!(webview_agent(invalid).is_none());
        }
    }
    #[test]
    fn exact_origins() {
        for value in [HOME, "https://connect.salesoftech.com/calls"] {
            assert!(trusted(&Url::parse(value).unwrap()))
        }
        for value in [
            "https://connect.salesof.tech.example.com/",
            "http://connect.salesof.tech/",
            "https://user@connect.salesof.tech/",
            "https://connect.salesof.tech:444/",
            "file:///tmp/index.html",
        ] {
            assert!(!trusted(&Url::parse(value).unwrap()))
        }
    }
    #[test]
    fn portal_only_accepts_typed_signals() {
        for raw in [
            r#"{"type":"update"}"#,
            r#"{"type":"notice","id":-1}"#,
            r#"{"type":"notice","id":1,"url":"https://example.com"}"#,
            r#"{"type":"notice","id":1,"preview":{"title":"Hi","body":"Test","url":"https://example.com"}}"#,
            r#"{"type":"ring","id":2,"kind":"direct","preview":{"title":"Hi","body":"Test"}}"#,
            r#"{"type":"ring","id":2,"kind":"other"}"#,
        ] {
            assert!(serde_json::from_str::<Signal>(raw).is_err());
        }
    }
    #[test]
    fn preview_is_scoped_to_delivery_and_never_reserves_a_real_id() {
        let mut s = Session {
            staff: true,
            last: Some(Instant::now()),
            ..Session::default()
        };
        assert_eq!(s.reserve(Target::Preview, false), None);
        s.delivery = Some(Delivery::System);
        assert_eq!(s.reserve(Target::Preview, true), None);
        let first = s.reserve(Target::Preview, false).unwrap();
        assert_eq!(s.reserve(Target::Preview, false), None);
        let normal = s.reserve(Target::Inbox(42), false).unwrap();
        s.clear_ring();
        s.last_preview = Some(Instant::now() - Duration::from_secs(6));
        let second = s.reserve(Target::Preview, false).unwrap();
        assert_eq!(s.take(first), None);
        assert_eq!(s.take(second), Some(Target::Preview));
        assert_eq!(s.take(normal), Some(Target::Inbox(42)));
        s.clear();
        s.delivery = Some(Delivery::Connect);
        s.last_preview = None;
        assert_eq!(s.reserve(Target::Preview, false), None);
        let key = s.reserve(Target::Preview, true).unwrap();
        s.clear();
        assert_eq!(s.take(key), None);
        assert!(serde_json::from_str::<Feature>(
            r#"{"type":"preview-notice","tone":"soft","volume":50,"custom":true,"id":1}"#
        )
        .is_err());
    }

    #[test]
    fn custom_permission_is_explicit_and_never_activates_system_messages() {
        let legacy = r#"{"type":"permission","enabled":true,"request":false,"generation":1}"#;
        assert!(matches!(
            serde_json::from_str::<Signal>(legacy),
            Ok(Signal::Permission { custom: false, .. })
        ));
        let mut s = Session {
            delivery: Some(Delivery::Connect),
            ..Session::default()
        };
        assert_eq!(s.reserve(Target::Inbox(1), true), None);
        s.staff = true;
        s.last = Some(Instant::now());
        assert_eq!(s.reserve(Target::Inbox(1), false), None);
        let key = s.reserve(Target::Inbox(1), true).unwrap();
        let call = Target::Call(2, CallKind::Direct);
        assert_eq!(s.reserve(call, true), None);
        assert!(s.reserve(call, false).is_some());
        s.clear();
        assert_eq!(s.take(key), None);
        assert_eq!(s.reserve(Target::Inbox(3), true), None);
        assert_eq!(s.reserve(call, false), None);
    }
    #[test]
    fn account_freshness_and_single_use() {
        let mut s = Session::default();
        assert!(!s.fresh());
        s.staff = true;
        s.last = Some(Instant::now());
        s.delivery = Some(Delivery::System);
        let token = s.reserve(Target::Inbox(1), false).unwrap();
        assert_eq!(s.take(token), Some(Target::Inbox(1)));
        assert_eq!(s.take(token), None);
        let ring = s.reserve(Target::Call(2, CallKind::Direct), false).unwrap();
        s.clear_ring();
        assert!(s.take(ring).is_none());
        let next = s.reserve(Target::Call(3, CallKind::Direct), false).unwrap();
        s.clear();
        assert!(s.take(next).is_none());
        s.last = Some(Instant::now() - Duration::from_secs(55));
        assert!(!s.fresh());
    }
}
