use std::sync::Mutex;

use tauri::{AppHandle, Builder, Manager, WebviewWindow, Wry};
#[cfg(not(windows))]
use tauri_plugin_autostart::ManagerExt;

// Keep only the most recent explicit destination while the web app is starting,
// signing in or protecting a draft. Never persist URLs or send arbitrary OS input.
#[derive(Default)]
struct PendingLink(Mutex<Option<String>>);

fn route(uri: &str) -> Option<&str> {
    let path = uri.strip_prefix("softconnect://open")?;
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

fn argument(args: &[String]) -> Option<&str> {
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

fn enqueue(app: &AppHandle, path: &str) {
    if let Ok(mut pending) = app.state::<PendingLink>().0.lock() {
        *pending = Some(path.to_owned());
    }
    crate::foreground(app);
    if let Some(window) = app.get_webview_window("main") {
        dispatch(&window);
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
    let Some(path) = links.0.lock().ok().and_then(|mut link| link.take()) else {
        return;
    };
    let detail = serde_json::Value::String(path.clone());
    if window
        .eval(format!(
            "window.dispatchEvent(new CustomEvent('connect:desktop-link',{{detail:{detail}}}))"
        ))
        .is_err()
    {
        if let Ok(mut pending) = links.0.lock() {
            pending.get_or_insert(path);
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
            assert_eq!(argument(&args), Some(path));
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
    fn reject_other_launch_arguments() {
        let uri = "softconnect://open/tasks/17".to_owned();
        assert!(argument(&[]).is_none());
        assert!(argument(std::slice::from_ref(&uri)).is_none());
        assert!(argument(&["app".into(), uri.clone(), "--flag".into()]).is_none());
        assert!(argument(&["app".into(), uri.clone(), uri]).is_none());
    }
}
