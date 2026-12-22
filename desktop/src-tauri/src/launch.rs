use std::{fs, path::Path, sync::Mutex};

use tauri::{AppHandle, Builder, Manager, WebviewWindow, Wry};
#[cfg(not(windows))]
use tauri_plugin_autostart::ManagerExt;

// Keep only the most recent explicit destination while the web app is starting,
// signing in or protecting a draft. Never persist URLs or send arbitrary OS input.
#[derive(Default)]
struct PendingLink(Mutex<Option<Destination>>);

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
    let builder = builder
        .manage(PendingLink::default())
        .plugin(tauri_plugin_deep_link::init());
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
                    enqueue(app, path);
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
    let Some(path) = argument(args) else {
        return false;
    };
    enqueue(app, path);
    true
}

fn enqueue(app: &AppHandle, destination: Destination) {
    if let Ok(mut pending) = app.state::<PendingLink>().0.lock() {
        *pending = Some(destination);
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
    let pending = app.state::<PendingLink>();
    let current = pending.0.lock().ok();
    startup_url(current.as_deref().and_then(Option::as_ref), proxy)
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
    let links = window.state::<PendingLink>();
    if !links.0.lock().is_ok_and(|pending| pending.is_some())
        || window.label() != "main"
        || !window.url().is_ok_and(|url| crate::trusted(&url))
    {
        return;
    }
    let session = window.state::<crate::Shell>();
    if !session.0.lock().is_ok_and(|s| s.fresh() && !s.blocked) {
        return;
    }
    let Some(destination) = links.0.lock().ok().and_then(|mut link| link.take()) else {
        return;
    };
    let detail = destination.detail();
    if window
        .eval(format!(
            "window.dispatchEvent(new CustomEvent('connect:desktop-link',{{detail:{detail}}}))"
        ))
        .is_err()
    {
        if let Ok(mut pending) = links.0.lock() {
            pending.get_or_insert(destination);
        }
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
