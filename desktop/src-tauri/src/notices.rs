//! OS notifications for the running desktop shell. Display text is separate
//! from activation, which carries only the native session's opaque key.
pub fn init() {
    platform::init();
}

pub fn permission(request: bool) -> Result<(), String> {
    #[cfg(windows)]
    return platform::permission(request);
    #[cfg(not(windows))]
    platform::permission(request).then_some(()).ok_or_else(|| "denied".into())
}

pub fn show(
    _app: &tauri::AppHandle,
    key: u64,
    call: bool,
    title: &str,
    body: &str,
    accept: &str,
    decline: &str,
) -> bool {
    if !valid_body(title) || !valid_body(body) || (call && (!valid_body(accept) || !valid_body(decline))) {
        return false;
    }
    platform::show(key, call, title, body, accept, decline)
}

pub fn clear_call() {
    platform::clear_call();
}

fn valid_body(body: &str) -> bool {
    !body.trim().is_empty() && body.len() <= 1024 && !body.chars().any(char::is_control)
}

#[cfg(any(windows, target_os = "macos"))]
extern "C" fn activate(key: u64) {
    // No unwinding across the native callback boundary. The owner and lifetime
    // of this opaque key are checked again by the main process.
    let _ = std::panic::catch_unwind(|| crate::activate_notice(key));
}

#[cfg(any(windows, target_os = "macos"))]
extern "C" fn call_action(key: u64, accept: bool) {
    let _ = std::panic::catch_unwind(|| crate::call_action(key, accept));
}

#[cfg(windows)]
mod platform {
    use super::{activate, call_action};
    use std::{
        sync::Mutex,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use tauri_winrt_notification::{Toast, ToastNotification};
    use windows::{
        core::{h, IInspectable, Interface, Result, HSTRING},
        Data::Xml::Dom::{XmlDocument, XmlElement},
        Foundation::{DateTime, IReference, PropertyValue, TypedEventHandler},
        UI::Notifications::{
            NotificationSetting, ToastActivatedEventArgs, ToastNotificationManager, ToastNotifier,
        },
        Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
    };

    // Must match both the NSIS Start menu shortcut and the Shell identity.
    // Falling back to a different app's AUMID would bypass user preferences.
    const APP_ID: &str = "tech.salesof.connect";
    #[test]
    fn notifications_use_the_installed_app_identity() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["identifier"], APP_ID);
        let shortcut = include_str!("../native/shortcuts.c");
        assert!(shortcut.contains(&format!("app_id[] = L\"{APP_ID}\"")));
    }

    const CALL_TAG: &str = "incoming";
    const CALL_GROUP: &str = "calls";
    struct ActiveCall {
        key: u64,
        expires: Instant,
        toast: ToastNotification,
    }

    static CALL: Mutex<Option<ActiveCall>> = Mutex::new(None);

    // Permission and delivery run on independent blocking pool threads. Keep
    // WinRT initialized until the last notifier operation on this thread.
    struct Apartment(bool);

    impl Apartment {
        fn enter() -> Result<Self> {
            match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
                Ok(()) => Ok(Self(true)),
                // The WebView UI thread already owns its STA.
                Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self(false)),
                Err(e) => Err(e),
            }
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { RoUninitialize() };
            }
        }
    }

    fn notifier() -> Result<ToastNotifier> {
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
    }

    pub fn init() {
        // Remove a banner left by an interrupted call from an earlier process.
        clear_call();
    }

    fn fault(stage: &str, error: windows::core::Error) -> String {
        format!("W-{stage}-{:08X}", error.code().0 as u32)
    }

    fn setting(value: Result<NotificationSetting>) -> std::result::Result<(), String> {
        match value {
            Ok(NotificationSetting::Enabled) => Ok(()),
            Ok(NotificationSetting::DisabledForApplication) => Err("app".into()),
            Ok(NotificationSetting::DisabledForUser) => Err("system".into()),
            Ok(NotificationSetting::DisabledByGroupPolicy) => Err("policy".into()),
            Ok(NotificationSetting::DisabledByManifest) => Err("manifest".into()),
            // A new unpackaged sender may not have a settings row until its first
            // toast. Only a missing row on an existing notifier gets this path.
            // Show still runs through Windows with our original ID and policy.
            Err(error) if error.code().0 as u32 == 0x80070490 => Ok(()),
            Err(error) => Err(fault("SETTING", error)),
            _ => Err("unavailable".into()),
        }
    }

    fn check() -> std::result::Result<(), String> {
        let sender = notifier().map_err(|error| fault("SENDER", error))?;
        setting(sender.Setting())
    }

    pub fn permission(_request: bool) -> std::result::Result<(), String> {
        let _apartment = Apartment::enter().map_err(|error| fault("INIT", error))?;
        check()
    }

    #[test]
    #[ignore = "only after installation in the disposable Windows package test"]
    fn installed_sender() {
        assert_eq!(std::env::var("RUNNER_ENVIRONMENT").as_deref(), Ok("github-hosted"));
        assert_eq!(std::env::var("GITHUB_REPOSITORY").as_deref(), Ok("SalesOfTech/soft-connect-launcher"));
        crate::shortcuts::prepare();
        let _apartment = Apartment::enter().unwrap();
        let sender = notifier().unwrap();
        let initial = sender.Setting();
        println!("Installed WinRT sender setting: {:?}", initial.as_ref().map(|s| s.0).map_err(|e| e.code()));
        if let Err(reason) = setting(initial) {
            // Hosted Windows Server images may lack a user notifications
            // platform. A disabled session cannot validate visible delivery.
            println!("WinRT unavailable on runner: {reason}");
            assert!(matches!(reason.as_str(), "policy" | "system" | "app" |
                "W-SETTING-803E0105" | "W-SETTING-80070422" | "W-SETTING-800706BA" | "W-SETTING-80070424"));
            return;
        }
        let doc = XmlDocument::new().unwrap();
        doc.LoadXml(h!(r#"<toast><visual><binding template="ToastGeneric"><text>SOFT.Connect</text><text>Installer check</text></binding></visual><audio silent="true"/></toast>"#)).unwrap();
        let toast = ToastNotification::CreateToastNotification(&doc).unwrap();
        toast.SetTag(h!("install-test")).unwrap();
        toast.SetGroup(h!("smoke")).unwrap();
        sender.Show(&toast).unwrap();
        println!("Installed WinRT sender Show accepted");
        std::thread::sleep(Duration::from_millis(1000));
        let history = ToastNotificationManager::History().unwrap();
        let id = HSTRING::from(APP_ID);
        let items = history.GetHistoryWithId(&id).unwrap();
        let found = (0..items.Size().unwrap()).any(|i| {
            items.GetAt(i).and_then(|item| item.Tag()).is_ok_and(|tag| tag == "install-test")
        });
        println!("WinRT test toast in history: {found}");
        let _ = sender.Hide(&toast);
        let _ = history.RemoveGroupedTagWithId(h!("install-test"), h!("smoke"), &id);
    }

    #[test]
    fn missing_sender_preferences_do_not_block_the_first_toast() {
        use windows::core::{Error, HRESULT};
        assert!(setting(Ok(NotificationSetting::Enabled)).is_ok());
        let missing = Error::from_hresult(HRESULT(0x80070490u32 as i32));
        assert!(setting(Err(missing)).is_ok());
        let denied = Error::from_hresult(HRESULT(0x80070005u32 as i32));
        assert_eq!(setting(Err(denied)).unwrap_err(), "W-SETTING-80070005");
        for (value, reason) in [
            (NotificationSetting::DisabledForApplication, "app"),
            (NotificationSetting::DisabledForUser, "system"),
            (NotificationSetting::DisabledByGroupPolicy, "policy"),
            (NotificationSetting::DisabledByManifest, "manifest"),
        ] {
            assert_eq!(setting(Ok(value)).unwrap_err(), reason);
        }
    }

    pub fn show(key: u64, call: bool, title: &str, body: &str, accept: &str, decline: &str) -> bool {
        let Ok(_apartment) = Apartment::enter() else {
            return false;
        };
        if check().is_err() {
            return false;
        }
        if call {
            return show_call(key, body, accept, decline).is_ok();
        }
        Toast::new(APP_ID)
            .title(title)
            .text1(body)
            .on_activated(move |_| {
                activate(key);
                Ok(())
            })
            .show()
            .is_ok()
    }

    // The high-level wrapper has no hide API. Keep exactly one native call
    // toast, tagged separately from chat notifications and silent under the
    // web client's ringtone. Never interpolate a string into executable XML.
    fn show_call(key: u64, body: &str, accept: &str, decline: &str) -> Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(h!(r#"<toast scenario="incomingCall" launch="open">
            <visual><binding template="ToastGeneric"><text>SOFT.Connect</text><text/></binding></visual>
            <actions>
                <action activationType="foreground" arguments="accept" content=""/>
                <action activationType="foreground" arguments="decline" content=""/>
            </actions>
            <audio silent="true"/>
        </toast>"#))?;
        let actions = doc.GetElementsByTagName(h!("action"))?;
        for (index, label) in [(0, accept), (1, decline)] {
            actions
                .Item(index)?
                .cast::<XmlElement>()?
                .SetAttribute(h!("content"), &HSTRING::from(label))?;
        }
        let text = doc.CreateTextNode(&HSTRING::from(body))?;
        doc.GetElementsByTagName(h!("text"))?
            .Item(1)?
            .AppendChild(&text)?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        toast.SetTag(&HSTRING::from(CALL_TAG))?;
        toast.SetGroup(&HSTRING::from(CALL_GROUP))?;
        // WinRT DateTime counts 100ns since 1601. Also expire after a minute if
        // the application dies without receiving the end-of-ring event.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let expiry: IReference<DateTime> = PropertyValue::CreateDateTime(DateTime {
            UniversalTime: (now.as_secs() as i64 + 11_644_473_600 + 60) * 10_000_000,
        })?
        .cast()?;
        toast.SetExpirationTime(&expiry)?;
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, event| {
                // In-process activation for the installed NSIS app. No protocol
                // handlers, external launch parameters or cold-start acceptance.
                let argument = event
                    .as_ref()
                    .and_then(|e| e.cast::<ToastActivatedEventArgs>().ok())
                    .and_then(|e| e.Arguments().ok())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let action = match argument.as_str() {
                    "accept" => Some(true),
                    "decline" => Some(false),
                    "" | "open" => None,
                    _ => return Ok(()),
                };
                {
                    let mut active = CALL.lock().unwrap_or_else(|e| e.into_inner());
                    if !active
                        .as_ref()
                        .is_some_and(|c| c.key == key && Instant::now() < c.expires)
                    {
                        return Ok(());
                    }
                    active.take();
                }
                if let Some(accept) = action {
                    call_action(key, accept);
                } else {
                    activate(key);
                }
                Ok(())
            },
        ))?;
        let n = notifier()?;
        let mut active = CALL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = active.take() {
            let _ = n.Hide(&old.toast);
        }
        n.Show(&toast)?;
        *active = Some(ActiveCall {
            key,
            expires: Instant::now() + Duration::from_secs(60),
            toast,
        });
        Ok(())
    }

    pub fn clear_call() {
        let Ok(_apartment) = Apartment::enter() else {
            return;
        };
        let mut active = CALL.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(call), Ok(n)) = (active.take(), notifier()) {
            let _ = n.Hide(&call.toast);
        }
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.RemoveGroupedTagWithId(
                &HSTRING::from(CALL_TAG),
                &HSTRING::from(CALL_GROUP),
                &HSTRING::from(APP_ID),
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{activate, call_action};
    use std::ffi::{c_char, CString};

    unsafe extern "C" {
        fn connect_notices_init(callback: extern "C" fn(u64), action: extern "C" fn(u64, bool));
        fn connect_notices_permission(request: bool) -> bool;
        fn connect_notices_show(
            key: u64,
            call: bool,
            title: *const c_char,
            body: *const c_char,
            accept: *const c_char,
            decline: *const c_char,
        ) -> bool;
        fn connect_notices_clear_call();
    }

    pub fn init() {
        // SAFETY: this is a process-lifetime function, not a borrowed closure.
        unsafe { connect_notices_init(activate, call_action) }
    }

    pub fn permission(request: bool) -> bool {
        // SAFETY: the Objective-C helper uses C booleans and no borrowed state.
        unsafe { connect_notices_permission(request) }
    }

    pub fn show(key: u64, call: bool, title: &str, body: &str, accept: &str, decline: &str) -> bool {
        let (Ok(title), Ok(text), Ok(accept), Ok(decline)) = (
            CString::new(title),
            CString::new(body),
            CString::new(accept),
            CString::new(decline),
        ) else {
            return false;
        };
        // SAFETY: NSString copies the valid UTF-8 before the native call returns.
        unsafe {
            connect_notices_show(
                key,
                call,
                title.as_ptr(),
                text.as_ptr(),
                accept.as_ptr(),
                decline.as_ptr(),
            )
        }
    }

    pub fn clear_call() {
        // SAFETY: no pointer arguments, native state is protected by the delegate.
        unsafe { connect_notices_clear_call() }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub fn init() {}
    pub fn permission(_: bool) -> bool {
        false
    }
    pub fn show(_: u64, _: bool, _: &str, _: &str, _: &str, _: &str) -> bool {
        false
    }
    pub fn clear_call() {}
}

#[cfg(test)]
mod tests {
    use super::valid_body;

    #[test]
    fn only_bounded_single_line_text_crosses_native_boundary() {
        assert!(valid_body("Входящий звонок"));
        assert!(valid_body("Nová zpráva"));
        for text in ["", "  ", "a\0b", "a\nb"] {
            assert!(!valid_body(text));
        }
        assert!(!valid_body(&"x".repeat(1025)));
    }
}
