//! Native-only updater. No commands, URLs or package bytes come from the webview.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use minisign_verify::{PublicKey, Signature};
use reqwest::{redirect::Policy, Client, StatusCode, Url};
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, Write},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{async_runtime, AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const MANIFEST_PATH: &str = "/api/desktop/latest";
const MANIFEST_LIMIT: usize = 1024 * 1024;
const PACKAGE_LIMIT: usize = 256 * 1024 * 1024;
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(15 * 60);
const STAGED_LIFETIME: Duration = Duration::from_secs(24 * 3600);

pub fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("macos", "aarch64") => Some("darwin-aarch64"),
        ("macos", "x86_64") => Some("darwin-x86_64"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateState {
    Disabled,
    Idle,
    Checking,
    Downloading,
    Current,
    Ready,
    Blocked,
    Installing,
    Failed,
}

fn trusted_key(key: Option<&str>) -> Option<&str> {
    let key = key?.trim();
    if key.is_empty() || key.len() > 4096 {
        return None;
    }
    let decoded = STANDARD.decode(key).ok()?;
    PublicKey::decode(std::str::from_utf8(&decoded).ok()?).ok()?;
    Some(key)
}

fn release_key() -> Option<&'static str> {
    trusted_key(option_env!("CONNECT_UPDATER_PUBLIC_KEY"))
}

pub fn enabled() -> bool {
    cfg!(any(target_os = "macos", windows)) && release_key().is_some()
}

fn manifest_for(page: &Url) -> Option<Url> {
    if !crate::trusted(page) {
        return None;
    }
    page.join(MANIFEST_PATH).ok()
}

// The server advertises the same canonical package on both domains. Validate
// that exact slot, then construct the request from the pinned WebView origin.
fn package_for(manifest: &Url, url: &Url, version: &str, target: &str) -> Option<Url> {
    let components: Vec<_> = version.split('.').collect();
    if !crate::trusted(manifest)
        || components.len() != 3
        || !components
            .iter()
            .all(|n| !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()))
        || !matches!(
            target,
            "windows-x86_64" | "darwin-x86_64" | "darwin-aarch64"
        )
    {
        return None;
    }
    let path = format!("/api/desktop/releases/{version}/{target}");
    if url.as_str() != format!("https://connect.salesof.tech{path}") {
        return None;
    }
    manifest.join(&path).ok()
}

fn same_site(page: &Url, endpoint: &Url) -> bool {
    crate::trusted(page) && crate::trusted(endpoint) && page.origin() == endpoint.origin()
}

// Read only the secure staff session for this update's pinned HTTPS origin. It stays
// entirely in native memory. Never attach credentials to a redirect or a URL
// provided by JavaScript. WebView2 cookie access must run off the UI thread.
async fn session_header(app: &AppHandle, endpoint: &Url) -> Result<reqwest::header::HeaderValue> {
    let window = app.get_webview_window("main").ok_or(Stop::Failed)?;
    let endpoint = endpoint.clone();
    async_runtime::spawn_blocking(move || {
        let host = endpoint.host_str().ok_or(Stop::Failed)?;
        if !same_site(&window.url().map_err(|_| Stop::Failed)?, &endpoint) {
            return Err(Stop::Failed);
        }
        let cookies = window
            .cookies_for_url(endpoint.clone())
            .map_err(|_| Stop::Failed)?;
        if !same_site(&window.url().map_err(|_| Stop::Failed)?, &endpoint) {
            return Err(Stop::Failed);
        }
        let cookie = cookies
            .iter()
            .find(|cookie| {
                cookie.name() == "PHPSESSID"
                    && cookie.secure() == Some(true)
                    && cookie.http_only() == Some(true)
                    && cookie.path() == Some("/")
                    && cookie
                        .domain()
                        .is_some_and(|domain| domain.trim_start_matches('.') == host)
            })
            .ok_or(Stop::Failed)?;
        let mut header =
            reqwest::header::HeaderValue::from_str(&format!("PHPSESSID={}", cookie.value()))
                .map_err(|_| Stop::Failed)?;
        header.set_sensitive(true);
        Ok(header)
    })
    .await
    .map_err(|_| Stop::Failed)?
}

enum Pending {
    // Anonymous temporary files are removed by the OS even on process exit.
    Package {
        metadata: Value,
        file: File,
        len: usize,
    },
    Restart,
}

enum Action {
    None,
    Check,
    Install(Pending),
}

struct Slot {
    state: UpdateState,
    next_check: Instant,
    pending: Option<(Instant, Pending)>,
}

impl Slot {
    fn new(enabled: bool) -> Self {
        Self {
            state: if enabled {
                UpdateState::Idle
            } else {
                UpdateState::Disabled
            },
            next_check: Instant::now(),
            pending: None,
        }
    }

    fn plan(&mut self, now: Instant, safe: bool, manual: bool) -> Action {
        use UpdateState::*;
        if matches!(self.state, Disabled | Checking | Downloading | Installing) {
            return Action::None;
        }
        if matches!(&self.pending, Some((at, Pending::Package { .. })) if now.duration_since(*at) >= STAGED_LIFETIME)
        {
            self.pending = None;
            self.next_check = now;
            self.state = Idle;
        }
        if !safe {
            if manual || self.pending.is_some() {
                self.state = Blocked;
            }
            return Action::None;
        }
        if self.pending.is_some() {
            if manual {
                if let Some((_, pending)) = self.pending.take() {
                    self.state = Installing;
                    return Action::Install(pending);
                }
            }
            self.state = Ready;
            return Action::None;
        }
        if manual || now >= self.next_check {
            self.state = Checking;
            return Action::Check;
        }
        if self.state == Blocked {
            self.state = Idle;
        }
        Action::None
    }
}

#[derive(Clone)]
pub struct Updates {
    slot: Arc<Mutex<Slot>>,
    can_update: fn(&AppHandle) -> bool,
    on_state: fn(&AppHandle, UpdateState),
}

enum Stop {
    Busy,
    Failed,
}

type Result<T> = std::result::Result<T, Stop>;

impl Updates {
    pub fn new(can_update: fn(&AppHandle) -> bool, on_state: fn(&AppHandle, UpdateState)) -> Self {
        Self {
            slot: Arc::new(Mutex::new(Slot::new(enabled()))),
            can_update,
            on_state,
        }
    }

    pub fn state(&self) -> UpdateState {
        self.slot
            .lock()
            .map_or(UpdateState::Disabled, |slot| slot.state)
    }

    pub fn ready_stamp(&self) -> Option<Instant> {
        let slot = self.slot.lock().ok()?;
        if slot.state != UpdateState::Ready {
            return None;
        }
        slot.pending.as_ref().map(|(at, _)| *at)
    }

    pub fn check_if_due(&self, app: &AppHandle) {
        self.advance(app, false);
    }

    pub fn on_tray_click(&self, app: &AppHandle) {
        self.advance(app, true);
    }

    fn advance(&self, app: &AppHandle, manual: bool) {
        let safe = (self.can_update)(app);
        let (action, change) = {
            let Ok(mut slot) = self.slot.lock() else {
                return;
            };
            let before = slot.state;
            let action = slot.plan(Instant::now(), safe, manual);
            (action, (before != slot.state).then_some(slot.state))
        };
        // Never hold the slot or the browser status lock across a tray callback.
        if let Some(state) = change {
            (self.on_state)(app, state);
        }
        let controller = self.clone();
        let app = app.clone();
        match action {
            Action::None => {}
            Action::Check => {
                async_runtime::spawn(async move {
                    let result = controller.download(&app).await;
                    controller.finish(&app, result);
                });
            }
            Action::Install(pending) => {
                async_runtime::spawn_blocking(move || {
                    let result = controller.install(&app, pending);
                    controller.finish(&app, result);
                });
            }
        }
    }

    fn finish(&self, app: &AppHandle, result: Result<Option<Pending>>) {
        let safe = (self.can_update)(app);
        let now = Instant::now();
        let state = {
            let Ok(mut slot) = self.slot.lock() else {
                return;
            };
            slot.next_check = now + CHECK_INTERVAL;
            slot.state = match result {
                Ok(Some(item)) => {
                    slot.pending = Some((now, item));
                    if safe {
                        UpdateState::Ready
                    } else {
                        UpdateState::Blocked
                    }
                }
                Ok(None) => UpdateState::Current,
                Err(Stop::Busy) => {
                    slot.next_check = now;
                    UpdateState::Blocked
                }
                Err(Stop::Failed) => {
                    slot.next_check = now + RETRY_INTERVAL;
                    UpdateState::Failed
                }
            };
            slot.state
        };
        (self.on_state)(app, state);
    }

    fn ensure_safe(&self, app: &AppHandle) -> Result<()> {
        if (self.can_update)(app) {
            Ok(())
        } else {
            Err(Stop::Busy)
        }
    }

    async fn download(&self, app: &AppHandle) -> Result<Option<Pending>> {
        self.ensure_safe(app)?;
        let key = release_key().ok_or(Stop::Failed)?;
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let agent = app
            .state::<crate::Shell>()
            .0
            .lock()
            .map_err(|_| Stop::Busy)?
            .agent
            .clone()
            .ok_or(Stop::Busy)?;
        let client = Client::builder()
            .user_agent(agent)
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| Stop::Failed)?;
        let window = app.get_webview_window("main").ok_or(Stop::Failed)?;
        let mut manifest =
            manifest_for(&window.url().map_err(|_| Stop::Failed)?).ok_or(Stop::Failed)?;
        let target = platform().ok_or(Stop::Failed)?;
        // A platform-only release must never prompt installations on the other OS.
        // The existing endpoint without this filter stays usable by older shells.
        manifest
            .query_pairs_mut()
            .append_pair("platform", target)
            .append_pair("clientVersion", env!("CARGO_PKG_VERSION"));
        let response = client
            .get(manifest.clone())
            .header(
                reqwest::header::COOKIE,
                session_header(app, &manifest).await?,
            )
            .timeout(Duration::from_secs(30))
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|_| Stop::Failed)?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let bytes = self.read_limited(app, response, MANIFEST_LIMIT).await?;
        let metadata = serde_json::from_slice(&bytes).map_err(|_| Stop::Failed)?;
        let Some((update, package)) = restore(app, key, metadata, &manifest)? else {
            return Ok(None);
        };
        self.ensure_safe(app)?;
        self.slot.lock().map_err(|_| Stop::Failed)?.state = UpdateState::Downloading;
        (self.on_state)(app, UpdateState::Downloading);
        let response = client
            .get(package.clone())
            .header(
                reqwest::header::COOKIE,
                session_header(app, &package).await?,
            )
            .timeout(Duration::from_secs(10 * 60))
            .send()
            .await
            .map_err(|_| Stop::Failed)?;
        let bytes = self.read_limited(app, response, PACKAGE_LIMIT).await?;
        self.ensure_safe(app)?;
        async_runtime::spawn_blocking(move || {
            update.verify(&bytes).map_err(|_| Stop::Failed)?;
            let mut file = tempfile::tempfile().map_err(|_| Stop::Failed)?;
            file.write_all(&bytes).map_err(|_| Stop::Failed)?;
            Ok(Some(Pending::Package {
                metadata: update.raw_json,
                file,
                len: bytes.len(),
            }))
        })
        .await
        .map_err(|_| Stop::Failed)?
    }

    async fn read_limited(
        &self,
        app: &AppHandle,
        mut response: reqwest::Response,
        limit: usize,
    ) -> Result<Vec<u8>> {
        if response.status() != StatusCode::OK
            || response.content_length().is_some_and(|n| n > limit as u64)
        {
            return Err(Stop::Failed);
        }
        let mut bytes = Vec::new();
        loop {
            self.ensure_safe(app)?;
            let Some(chunk) = response.chunk().await.map_err(|_| Stop::Failed)? else {
                break;
            };
            if chunk.len() > limit - bytes.len() {
                return Err(Stop::Failed);
            }
            bytes.try_reserve(chunk.len()).map_err(|_| Stop::Failed)?;
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    fn install(&self, app: &AppHandle, mut pending: Pending) -> Result<Option<Pending>> {
        if !(self.can_update)(app) {
            return Ok(Some(pending));
        }
        if let Pending::Package {
            metadata,
            file,
            len,
        } = &mut pending
        {
            let key = release_key().ok_or(Stop::Failed)?;
            let window = app.get_webview_window("main").ok_or(Stop::Failed)?;
            let manifest =
                manifest_for(&window.url().map_err(|_| Stop::Failed)?).ok_or(Stop::Failed)?;
            let (update, _) =
                restore(app, key, metadata.clone(), &manifest)?.ok_or(Stop::Failed)?;
            file.rewind().map_err(|_| Stop::Failed)?;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(*len).map_err(|_| Stop::Failed)?;
            bytes.resize(*len, 0);
            file.read_exact(&mut bytes).map_err(|_| Stop::Failed)?;
            if !(self.can_update)(app) {
                return Ok(Some(pending));
            }
            // install() rechecks the signature and the signed version. On Windows
            // it exits only after the native installer has successfully launched.
            update.install(bytes).map_err(|_| Stop::Failed)?;
        }
        drop(pending);
        // Installing the bundle can take time on macOS. A call may have started
        // since the click. In that case even restart needs a new, explicit click.
        if !(self.can_update)(app) {
            return Ok(Some(Pending::Restart));
        }
        app.restart()
    }
}

fn restore(
    app: &AppHandle,
    key: &str,
    metadata: Value,
    manifest: &Url,
) -> Result<Option<(Update, Url)>> {
    // restore_update performs the plugin's native platform/version selection
    // and *requires* the signed version in the artifact's trusted comment.
    let update = app
        .updater_builder()
        .pubkey(key)
        .endpoints(vec![manifest.clone()])
        .map_err(|_| Stop::Failed)?
        .version_comparator(|current, release| release.version > current)
        .build()
        .map_err(|_| Stop::Failed)?
        .restore_update(metadata)
        .map_err(|_| Stop::Failed)?;
    if let Some(item) = update {
        let package = package_for(
            manifest,
            &item.download_url,
            &item.version,
            platform().ok_or(Stop::Failed)?,
        )
        .ok_or(Stop::Failed)?;
        let signature = STANDARD.decode(&item.signature).map_err(|_| Stop::Failed)?;
        Signature::decode(std::str::from_utf8(&signature).map_err(|_| Stop::Failed)?)
            .map_err(|_| Stop::Failed)?;
        return Ok(Some((item, package)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_or_invalid_key() {
        for key in [
            None,
            Some(""),
            Some("   "),
            Some("not a public key"),
            Some("YWJjZA=="),
        ] {
            assert!(trusted_key(key).is_none());
        }
    }

    #[test]
    fn update_requests_stay_on_the_signed_in_domain() {
        for origin in [
            "https://connect.salesof.tech",
            "https://connect.salesoftech.com",
        ] {
            let page = Url::parse(&format!("{origin}/tasks/42?filter=1#test")).unwrap();
            let mut manifest = manifest_for(&page).unwrap();
            assert_eq!(manifest.as_str(), format!("{origin}/api/desktop/latest"));
            manifest
                .query_pairs_mut()
                .append_pair("clientVersion", "1.2.2");
            let other = if origin.ends_with(".com") {
                "https://connect.salesof.tech"
            } else {
                "https://connect.salesoftech.com"
            };
            for target in ["windows-x86_64", "darwin-aarch64", "darwin-x86_64"] {
                let path = format!("/api/desktop/releases/1.2.3/{target}");
                let canonical = Url::parse(&format!("https://connect.salesof.tech{path}")).unwrap();
                let request = package_for(&manifest, &canonical, "1.2.3", target).unwrap();
                assert_eq!(request.as_str(), format!("{origin}{path}"));
                for endpoint in [&manifest, &request] {
                    assert!(same_site(&page, endpoint));
                    assert!(!same_site(&Url::parse(other).unwrap(), endpoint));
                }
            }
        }
        for url in [
            "http://connect.salesoftech.com/",
            "https://connect.salesoftech.com:777/",
            "https://connect.salesoftech.com.invalid/",
            "https://user@connect.salesoftech.com/",
            "tauri://localhost/",
        ] {
            assert!(manifest_for(&Url::parse(url).unwrap()).is_none());
        }
    }

    #[test]
    fn only_canonical_release_for_this_version_and_platform_is_allowed() {
        let manifest = Url::parse("https://connect.salesoftech.com/api/desktop/latest").unwrap();
        for url in [
            "https://connect.salesoftech.com/api/desktop/releases/1.2.3/windows-x86_64",
            "https://connect.salesof.tech/api/desktop/releases/1.2.4/windows-x86_64",
            "https://connect.salesof.tech/api/desktop/releases/1.2.3/darwin-aarch64",
            "http://connect.salesof.tech/api/desktop/releases/1.2.3/windows-x86_64",
            "https://connect.salesof.tech:444/api/desktop/releases/1.2.3/windows-x86_64",
            "https://connect.salesof.tech.example/api/desktop/releases/1.2.3/windows-x86_64",
            "https://other@connect.salesof.tech/api/desktop/releases/1.2.3/windows-x86_64",
            "https://connect.salesof.tech/desktop2/x",
            "https://connect.salesof.tech/api/desktop/releases/%2E%2E/x",
            "https://connect.salesof.tech/api/desktop/releases/x%2Fy",
            "https://connect.salesof.tech/api/desktop/releases/1.2.3/windows-x86_64?token=bad",
            "https://connect.salesof.tech/api/desktop/releases/1.2.3/windows-x86_64#fragment",
        ] {
            assert!(package_for(
                &manifest,
                &Url::parse(url).unwrap(),
                "1.2.3",
                "windows-x86_64"
            )
            .is_none());
        }
    }

    #[test]
    fn disabled_stale_and_concurrent_checks_do_nothing() {
        let mut slot = Slot::new(false);
        let now = Instant::now();
        assert!(matches!(slot.plan(now, true, true), Action::None));
        slot.state = UpdateState::Idle;
        assert!(matches!(slot.plan(now, false, false), Action::None));
        assert!(matches!(slot.plan(now, true, false), Action::Check));
        assert!(matches!(slot.plan(now, true, true), Action::None));
        slot.state = UpdateState::Failed;
        slot.next_check = now + RETRY_INTERVAL;
        assert!(matches!(slot.plan(now, true, false), Action::None));
        assert!(matches!(
            slot.plan(now + RETRY_INTERVAL, true, false),
            Action::Check
        ));
    }

    #[test]
    fn a_blocked_install_never_resumes_without_another_tray_click() {
        let mut slot = Slot::new(true);
        let now = Instant::now();
        slot.pending = Some((now, Pending::Restart));
        assert!(matches!(slot.plan(now, false, true), Action::None));
        assert_eq!(slot.state, UpdateState::Blocked);
        assert!(matches!(slot.plan(now, true, false), Action::None));
        assert_eq!(slot.state, UpdateState::Ready);
        assert!(matches!(slot.plan(now, true, true), Action::Install(_)));
        assert!(matches!(slot.plan(now, true, true), Action::None));
    }

    #[test]
    fn an_expired_download_is_discarded_instead_of_installing() {
        let mut slot = Slot::new(true);
        let now = Instant::now();
        slot.pending = Some((
            now,
            Pending::Package {
                metadata: Value::Null,
                file: tempfile::tempfile().unwrap(),
                len: 0,
            },
        ));
        assert!(matches!(
            slot.plan(now + STAGED_LIFETIME, true, true),
            Action::Check
        ));
        assert!(slot.pending.is_none());
    }
}
