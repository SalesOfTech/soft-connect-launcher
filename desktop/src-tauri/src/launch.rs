use std::{
    fs,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tauri::{AppHandle, Builder, Manager, WebviewWindow, Wry};
#[cfg(not(windows))]
use tauri_plugin_autostart::ManagerExt;

const NAVIGATION_TTL: Duration = Duration::from_secs(30);

enum Command {
    Link(Destination),
    Section(&'static str),
}

// Links and menu commands share one slot under the staff session lock. Only the
// most recent choice can run, including during sign-in or while editing a draft.
pub(super) struct PendingNavigation {
    command: Command,
    deadline: Instant,
    expires_at: u128,
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

impl PendingNavigation {
    fn new(command: Command) -> Self {
        Self {
            command,
            deadline: Instant::now() + NAVIGATION_TTL,
            expires_at: unix_ms() + NAVIGATION_TTL.as_millis(),
        }
    }

    fn expired(&self, now: Instant, wall_ms: u128) -> bool {
        now >= self.deadline || wall_ms >= self.expires_at
    }

    fn script(&self, now: Instant, wall_ms: u128) -> String {
        let (event, detail) = match &self.command {
            Command::Link(link) => ("connect:desktop-link", link.detail()),
            Command::Section(name) => ("connect:desktop-section", serde_json::json!(name)),
        };
        // Keep v1 detail intact. New pages also use the original deadline while
        // a modal is open. Check it in JS too, in case the webview was asleep.
        // A backwards wall-clock adjustment must not renew the time spent here.
        let remaining = self.deadline.saturating_duration_since(now);
        let expires = self.expires_at.min(wall_ms + remaining.as_millis());
        format!(
            "if(Date.now() < {expires}) window.dispatchEvent(Object.assign(new CustomEvent('{event}',{{detail:{detail}}}),{{connectExpiresAt:{expires}}}))"
        )
    }
}

struct Destination {
    path: String,
    handoff: Option<String>,
    proxy: bool,
}

impl Destination {
    fn detail(&self) -> serde_json::Value {
        match &self.handoff {
            Some(id) => serde_json::json!({ "path": self.path, "handoff": id }),
            None => serde_json::Value::String(self.path.clone()),
        }
    }
}

fn route(uri: &str) -> Option<Destination> {
    let (address, handoff) = match uri.split_once("#handoff=") {
        Some((address, id)) => {
            if id.len() != 32 || !id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            (address, Some(id.to_owned()))
        }
        None => (uri, None),
    };
    // The correlation ID grants no access. Never forward a raw URL, token,
    // query string, or host provided by the caller to the webview.
    let (path, proxy) = if let Some(path) = address.strip_prefix("softconnect://open") {
        (path, false)
    } else if handoff.is_some() {
        (address.strip_prefix("softconnect://proxy")?, true)
    } else {
        return None;
    };
    Some(Destination {
        path: allowed_path(path)?.to_owned(),
        handoff,
        proxy,
    })
}

fn allowed_path(path: &str) -> Option<&str> {
    match path {
        "/home" | "/chats" | "/chats/voice" | "/tickets" | "/tasks" | "/projects"
        | "/knowledge" | "/mail" | "/accesses" => Some(path),
        _ => {
            let (section, id) = path.rsplit_once('/')?;
            if !matches!(
                section,
                "/tickets"
                    | "/tasks"
                    | "/projects"
                    | "/knowledge"
                    | "/chats/groups"
                    | "/chats/direct"
            ) || id.len() > 10
                || id.starts_with('0')
                || !id.bytes().all(|b| b.is_ascii_digit())
                || id.parse::<i32>().is_err()
            {
                return None;
            }
            Some(path)
        }
    }
}

fn argument(args: &[String]) -> Option<Destination> {
    let [_, uri] = args else { return None };
    route(uri)
}

pub(super) fn install(builder: Builder<Wry>) -> Builder<Wry> {
    // The signed installer / app bundle owns scheme registration. Don't claim a
    // global URL handler at runtime or expose either plugin to remote JavaScript.
    let builder = builder.plugin(tauri_plugin_deep_link::init());
    #[cfg(not(windows))]
    let builder = builder.plugin(
        tauri_plugin_autostart::Builder::new()
            .app_name("SOFT.Connect")
            .build(),
    );
    builder
}

pub(super) fn setup(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        use tauri_plugin_deep_link::DeepLinkExt;

        fn receive(app: &AppHandle, urls: &[url::Url]) {
            if let [url] = urls {
                if let Some(path) = route(url.as_str()) {
                    enqueue(app, Command::Link(path));
                }
            }
        }

        let target = app.clone();
        app.deep_link()
            .on_open_url(move |event| receive(&target, &event.urls()));
        if let Ok(Some(urls)) = app.deep_link().get_current() {
            receive(app, &urls);
            return;
        }
    }
    // Windows delivers the URL as the only argument. Validate the original
    // string, before any URL library can normalize path components.
    if let Some(args) = std::env::args_os()
        .take(3)
        .map(|arg| arg.into_string().ok())
        .collect::<Option<Vec<_>>>()
    {
        from_args(app, &args);
    }
}

pub(super) fn from_args(app: &AppHandle, args: &[String]) -> bool {
    if let Some(link) = argument(args) {
        enqueue(app, Command::Link(link));
    } else if let Some(name) = crate::section_args(args) {
        open_section(app, name);
    } else {
        return false;
    }
    true
}

pub(super) fn open_section(app: &AppHandle, name: &'static str) {
    enqueue(app, Command::Section(name));
}

fn enqueue(app: &AppHandle, command: Command) {
    if let Ok(mut session) = app.state::<crate::Shell>().0.lock() {
        session.navigation = Some(PendingNavigation::new(command));
    }
    crate::foreground(app);
    if let Some(window) = app.get_webview_window("main") {
        dispatch(&window);
    }
}

// A zero-byte marker belongs to this OS profile, not to an application
// session. Never store a URL or move sign-in data between the two origins.
const PROXY_MARKER: &str = "use-proxy";

fn uses_proxy(config: &Path) -> bool {
    fs::symlink_metadata(config.join(PROXY_MARKER))
        .is_ok_and(|entry| entry.is_file() && entry.len() == 0)
}

fn remember_host(config: &Path, host: Option<&str>) {
    let marker = config.join(PROXY_MARKER);
    match host {
        Some("connect.salesoftech.com") => {
            if fs::create_dir_all(config).is_ok() {
                let _ = fs::File::create_new(marker);
            }
        }
        Some("connect.salesof.tech") => {
            let _ = fs::remove_file(marker);
        }
        _ => {}
    }
}

// Only called when creating the main window. An already running instance
// keeps its current origin, session and drafts, including on a proxy link.
pub(super) fn initial_home(app: &AppHandle) -> &'static str {
    let proxy = app
        .path()
        .app_config_dir()
        .is_ok_and(|dir| uses_proxy(&dir));
    let shell = app.state::<crate::Shell>();
    let session = shell.0.lock().ok();
    let link = session
        .as_ref()
        .and_then(|s| s.navigation.as_ref())
        .and_then(|pending| match &pending.command {
            Command::Link(link) if !pending.expired(Instant::now(), unix_ms()) => Some(link),
            _ => None,
        });
    startup_url(link, proxy)
}

fn startup_url(destination: Option<&Destination>, remembered_proxy: bool) -> &'static str {
    if destination.map_or(remembered_proxy, |link| link.proxy) {
        "https://connect.salesoftech.com/"
    } else {
        crate::HOME
    }
}

// A link alone never changes the preference. Remember the actual trusted
// page once the staff session is ready, including after a cold start.
pub(super) fn staff_ready(app: &AppHandle, page: &url::Url) {
    if let Ok(config) = app.path().app_config_dir() {
        remember_host(&config, page.host_str());
    }
}

pub(super) fn dispatch(window: &WebviewWindow) {
    if window.label() != "main"
        || !window
            .state::<crate::Shell>()
            .0
            .lock()
            .is_ok_and(|s| s.navigation.is_some())
    {
        return;
    }
    // Recheck the page and the current slot on the UI thread, not when the
    // callback is queued. A failed submission cannot resurrect a cleared link.
    let view = window.clone();
    let _ = window.run_on_main_thread(move || {
        if !view.url().is_ok_and(|url| crate::trusted(&url)) {
            return;
        }
        let shell = view.state::<crate::Shell>();
        let Ok(mut session) = shell.0.lock() else {
            return;
        };
        deliver(&mut session, Instant::now(), unix_ms(), |script| {
            view.eval(script).is_ok()
        });
    });
}

fn deliver(
    session: &mut crate::Session,
    now: Instant,
    wall_ms: u128,
    submit: impl FnOnce(String) -> bool,
) {
    let Some(pending) = session.navigation.as_ref() else {
        return;
    };
    if pending.expired(now, wall_ms)
        || (session.fresh() && !session.blocked && submit(pending.script(now, wall_ms)))
    {
        session.navigation = None;
    }
}

#[cfg(not(windows))]
pub(super) fn autostart(app: &AppHandle, enabled: Option<bool>) -> Result<bool, String> {
    let manager = app.autolaunch();
    let unavailable = |_| "autostart_unavailable".to_owned();
    match enabled {
        Some(true) => manager.enable().map_err(unavailable)?,
        Some(false) => manager.disable().map_err(unavailable)?,
        None => (),
    }
    let active = manager.is_enabled().map_err(unavailable)?;
    if enabled.is_some_and(|wanted| wanted != active) {
        return Err("autostart_unavailable".into());
    }
    Ok(active)
}

// The plugin's Windows backend can write machine-wide settings when elevated
// and re-enable a disabled Task Manager item. Keep both choices with the user.
#[cfg(windows)]
pub(super) fn autostart(_: &AppHandle, enabled: Option<bool>) -> Result<bool, String> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_registry::CURRENT_USER;
    const NAME: &str = "SOFT.Connect";
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const ERROR: &str = "autostart_unavailable";

    fn optional<T>(result: windows_registry::Result<T>) -> Result<Option<T>, String> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
            Err(_) => Err(ERROR.into()),
        }
    }
    let exe = tauri::utils::platform::current_exe().map_err(|_| ERROR)?;
    let path = exe.to_str().ok_or(ERROR)?;
    // Rust canonicalizes Windows paths to \\?\C:\...; shell startup expects a
    // normal local drive path. Never register a network share or arguments.
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if path.contains('"')
        || !matches!(
            path.as_bytes(),
            [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
        )
    {
        return Err(ERROR.into());
    }
    let command = format!("\"{path}\"");
    let registered = || {
        let value = optional(CURRENT_USER.open(RUN).and_then(|key| key.get_string(NAME)))?;
        match value {
            Some(value) if !value.eq_ignore_ascii_case(&command) => Err(ERROR.to_owned()),
            Some(_) => Ok(true),
            None => Ok(false),
        }
    };
    let exists = registered()?;
    let allowed = if (exists || enabled == Some(true)) && enabled != Some(false) {
        // Inspect only, never modify, the user's separate Startup Apps setting.
        optional(
            CURRENT_USER
                .open(APPROVED)
                .and_then(|key| key.get_value(NAME)),
        )?
        .is_none_or(|value| {
            value.len() >= 12 && value[value.len() - 8..].iter().all(|byte| *byte == 0)
        })
    } else {
        true
    };
    match enabled {
        None => return Ok(exists && allowed),
        Some(true) if !allowed || command.encode_utf16().count() > 260 => return Err(ERROR.into()),
        Some(true) if !exists => CURRENT_USER
            .create(RUN)
            .and_then(|key| key.set_string(NAME, &command))
            .map_err(|_| ERROR)?,
        Some(false) if exists => CURRENT_USER
            .options()
            .write()
            .open(RUN)
            .and_then(|key| key.remove_value(NAME))
            .map_err(|_| ERROR)?,
        _ => (),
    }
    let active = registered()?;
    if Some(active) != enabled {
        return Err(ERROR.into());
    }
    Ok(active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_navigation_expires_on_timeout_or_sleep_even_while_blocked() {
        assert_eq!(NAVIGATION_TTL, Duration::from_secs(30));
        // Either clock reaching the boundary suffices, even if the other lags.
        for (monotonic_lag, wall_lag) in [(0, 1_u128), (1, 0)] {
            let pending = PendingNavigation::new(Command::Section("tasks"));
            let now = pending.deadline - Duration::from_millis(monotonic_lag);
            let wall = pending.expires_at - wall_lag;
            let mut session = crate::Session {
                navigation: Some(pending),
                ..Default::default()
            };
            deliver(&mut session, now, wall, |_| panic!("expired command"));
            assert!(session.navigation.is_none());
        }
    }

    #[test]
    fn only_the_last_command_runs_once_and_a_retry_keeps_its_deadline() {
        let link = route("softconnect://open/tasks/42").unwrap();
        let mut session = crate::Session {
            staff: true,
            last: Some(Instant::now()),
            blocked: true,
            navigation: Some(PendingNavigation::new(Command::Link(link))),
            ..Default::default()
        };
        deliver(&mut session, Instant::now(), unix_ms(), |_| panic!("blocked"));
        assert!(session.navigation.is_some());
        let newer = PendingNavigation::new(Command::Section("voice"));
        let expires = newer.expires_at;
        let now = newer.deadline - Duration::from_millis(1);
        session.navigation = Some(newer);
        session.blocked = false;
        deliver(&mut session, now, expires - 1, |_| false);
        assert_eq!(session.navigation.as_ref().unwrap().expires_at, expires);
        deliver(&mut session, now, expires - 1, |script| {
            assert!(script.contains("connect:desktop-section"));
            assert!(script.contains(r#"detail:"voice""#));
            assert!(script.contains(&format!("connectExpiresAt:{expires}")));
            true
        });
        assert!(session.navigation.is_none());
        deliver(&mut session, now, expires - 1, |_| panic!("duplicate"));
    }

    #[test]
    fn initial_login_preserves_a_link_but_logout_discards_both_kinds_of_command() {
        for command in [
            Command::Link(route("softconnect://open/tickets/7").unwrap()),
            Command::Section("chats"),
        ] {
            let mut session = crate::Session {
                navigation: Some(PendingNavigation::new(command)),
                blocked: false,
                ..Default::default()
            };
            session.leave_staff();
            deliver(&mut session, Instant::now(), unix_ms(), |_| {
                panic!("signed out")
            });
            session.staff = true;
            deliver(&mut session, Instant::now(), unix_ms(), |_| {
                panic!("no heartbeat")
            });
            assert!(session.navigation.is_some());
            session.last = Some(Instant::now());
            session.leave_staff();
            session.staff = true;
            deliver(&mut session, Instant::now(), unix_ms(), |_| {
                panic!("next user")
            });
            assert!(session.navigation.is_none());
        }
    }

    #[test]
    fn links_allow_only_internal_views_and_canonical_numeric_ids() {
        for path in [
            "/home",
            "/chats",
            "/chats/voice",
            "/tickets",
            "/tasks",
            "/projects",
            "/knowledge",
            "/mail",
            "/accesses",
            "/tasks/123",
            "/tickets/1",
            "/projects/2",
            "/knowledge/3",
            "/chats/direct/2147483647",
            "/chats/groups/4",
        ] {
            let args = ["app".to_owned(), format!("softconnect://open{path}")];
            let link = argument(&args).unwrap();
            assert_eq!(link.detail(), path);
            assert_eq!(startup_url(Some(&link), true), crate::HOME);
        }
        for value in [
            "",
            "https://connect.salesof.tech/tasks/1",
            "softconnect://external/tasks/1",
            "softconnect://open.foo/tasks/1",
            "softconnect://user@open/tasks/1",
            "softconnect://open:42/tasks/1",
            "softconnect://open//tasks/1",
            "softconnect://open/tasks/",
            "softconnect://open/tasks/0",
            "softconnect://open/tasks/001",
            "softconnect://open/tasks/+1",
            "softconnect://open/tasks/-1",
            "softconnect://open/tasks/2147483648",
            "softconnect://open/tasks/1#x",
            "softconnect://open/tasks/1?",
            "softconnect://open/tasks/1?token=x",
            "softconnect://open/tasks/1/",
            "softconnect://open/tasks/%31",
            "softconnect://open/tasks/../tickets/1",
            "softconnect://open/tasks/1\n",
            "softconnect://open/tasks/1';",
            "softconnect://open/tasks/1\\2",
            "softconnect://open/chats/voice/1",
            "softconnect://open/chats/telegram/1",
            "softconnect://open/accesses/1",
            "softconnect://open/admin",
            "--connect-section=tasks",
        ] {
            assert!(route(value).is_none());
        }
    }

    #[test]
    fn handoff_only_selects_fixed_hosts_and_preserves_the_path_allowlist() {
        const ID: &str = "0123456789abcdef0123456789abcdef";
        assert_eq!(startup_url(None, false), crate::HOME);
        for (host, home) in [
            ("open", crate::HOME),
            ("proxy", "https://connect.salesoftech.com/"),
        ] {
            for path in ["/tickets/123", "/tasks/2", "/chats/direct/1", "/home"] {
                let uri = format!("softconnect://{host}{path}#handoff={ID}");
                let link = argument(&["app".to_owned(), uri]).unwrap();
                assert_eq!(startup_url(Some(&link), false), home);
                assert_eq!(startup_url(Some(&link), true), home);
                assert_eq!(
                    link.detail(),
                    serde_json::json!({"path": path, "handoff": ID})
                );
            }
            for suffix in [
                "/tasks/1#handoff=",
                "/tasks/1#handoff=0123456789abcdef0123456789abcde",
                "/tasks/1#handoff=0123456789abcdef0123456789abcdef0",
                "/tasks/1#handoff=0123456789ABCDEF0123456789abcdef",
                "/tasks/1#handoff=0123456789abcdef0123456789abcdeg",
                "/tasks/1#handoff=0123456789abcdef0123456789abcdef#other",
                "/tasks/1#handoff=0123456789abcdef0123456789abcdef?x=1",
                "/tasks/1#other=0123456789abcdef0123456789abcdef",
            ] {
                assert!(route(&format!("softconnect://{host}{suffix}")).is_none());
            }
            for path in [
                "/tasks/001",
                "/tasks/%31",
                "/tasks/0",
                "/tasks/1?filter=x",
                "/tasks/1#",
                "/admin",
                "/login",
                "/chats/telegram/1",
                "/tasks/../tickets/1",
            ] {
                assert!(route(&format!("softconnect://{host}{path}#handoff={ID}")).is_none());
            }
        }
        assert!(route("softconnect://proxy/tasks/1").is_none());
        assert!(route(&format!("softconnect://proxy.invalid/tasks/1#handoff={ID}")).is_none());
    }

    #[test]
    fn restart_remembers_only_the_confirmed_host_until_primary_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let restart = || startup_url(None, uses_proxy(&config));
        assert_eq!(restart(), crate::HOME);
        remember_host(&config, Some("connect.salesoftech.com"));
        assert_eq!(restart(), "https://connect.salesoftech.com/");
        assert_eq!(fs::read(config.join(PROXY_MARKER)).unwrap(), b"");
        // Opening a different destination, before authentication, cannot
        // replace the last successful choice.
        let link = route("softconnect://open/tasks/42").unwrap();
        assert_eq!(startup_url(Some(&link), uses_proxy(&config)), crate::HOME);
        remember_host(&config, Some("other.invalid"));
        assert_eq!(restart(), "https://connect.salesoftech.com/");
        remember_host(&config, Some("connect.salesof.tech"));
        assert_eq!(restart(), crate::HOME);
        assert!(!config.join(PROXY_MARKER).exists());
        fs::write(config.join(PROXY_MARKER), b"invalid").unwrap();
        assert_eq!(restart(), crate::HOME);
    }

    #[test]
    fn reject_other_launch_arguments() {
        let uri = "softconnect://open/tasks/17".to_owned();
        assert!(argument(&[]).is_none());
        assert!(argument(std::slice::from_ref(&uri)).is_none());
        assert!(argument(&["app".into(), uri.clone(), "--flag".into()]).is_none());
        assert!(argument(&["app".into(), uri.clone(), uri]).is_none());
    }
}
