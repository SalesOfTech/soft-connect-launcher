//! Write-only, session-bound downloads. The page supplies bytes, never a
//! destination, network request, or command. Paths stay in this process.
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const LIMIT: u64 = 5 * 1024 * 1024 * 1024;
const CHUNK: usize = 192 * 1024;
const MAX_ACTIVE: usize = 8;
const IDLE: Duration = Duration::from_secs(15 * 60);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Action {
    GetSettings {},
    SetMode {
        mode: Mode,
    },
    Begin {
        name: String,
        size: Option<u64>,
    },
    Write {
        id: String,
        offset: u64,
        data: String,
    },
    Finish {
        id: String,
        size: Option<u64>,
    },
    Cancel {
        id: String,
    },
}

#[derive(Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Ask,
    Downloads,
    Custom,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    mode: Mode,
    directory: Option<PathBuf>,
}

impl Settings {
    fn load(config: &Path) -> Self {
        if !fs::symlink_metadata(config).is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024) {
            return Self::default();
        }
        fs::read(config)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, config: &Path, revoked: &AtomicBool) -> Option<()> {
        let parent = config.parent()?;
        fs::create_dir_all(parent).ok()?;
        let mut file = NamedTempFile::new_in(parent).ok()?;
        serde_json::to_writer(&mut file, self).ok()?;
        file.as_file().sync_all().ok()?;
        if revoked.load(Ordering::Acquire) {
            return None;
        }
        file.persist(config).ok()?;
        Some(())
    }

    fn directory<'a>(&'a self, downloads: Option<&'a Path>) -> Option<&'a Path> {
        match self.mode {
            Mode::Ask => None,
            Mode::Downloads => downloads,
            Mode::Custom => self.directory.as_deref(),
        }
    }

    fn public(&self, downloads: Option<&Path>) -> Value {
        let folder = self
            .directory(downloads)
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        json!({ "mode": self.mode, "folder": folder })
    }
}

// Treat names identically on both systems. Disallow device aliases, alternate
// data streams, hidden names, and characters that can disguise an extension.
fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 235
        || name.starts_with('.')
        || name.ends_with('.')
        || name.trim() != name
        || name.chars().any(|c| {
            c.is_control()
                || "/\\:*?\"<>|".contains(c)
                || matches!(
                    c,
                    '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' |
                    '\u{2066}'..='\u{2069}' | '\u{feff}'
                )
        })
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].into_iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    })
}

// Executables, shortcuts, scripts and unrecognized formats always need an
// explicit native Save As operation, even with an automatic destination.
fn automatic(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    const TYPES: &[&str] = &[
        "txt", "pdf", "csv", "docx", "xlsx", "pptx", "odt", "ods", "odp", "png", "jpg", "jpeg",
        "gif", "webp", "bmp", "heic", "avif", "tif", "tiff", "mp3", "ogg", "wav", "m4a", "mp4",
        "mov", "webm", "mkv", "zip", "7z", "rar",
    ];
    TYPES.contains(&ext.to_ascii_lowercase().as_str())
}

struct Job {
    file: NamedTempFile,
    destination: PathBuf,
    expected: Option<u64>,
    offset: u64,
    touched: Instant,
}

#[derive(Default)]
struct Store {
    jobs: HashMap<String, Job>,
}

impl Store {
    fn begin(&mut self, path: &Path, size: Option<u64>) -> Option<Value> {
        if self.jobs.len() >= MAX_ACTIVE || size.is_some_and(|n| n > LIMIT) || !path.is_absolute() {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        if !valid_name(name) {
            return None;
        }
        let parent = path.parent()?.canonicalize().ok()?;
        let stem = path.file_stem()?.to_str()?;
        let ext = name.strip_prefix(stem)?;
        let destination = (0..1000).find_map(|index| {
            let candidate = parent.join(if index == 0 {
                name.to_owned()
            } else {
                format!("{stem} ({index}){ext}")
            });
            let free = fs::symlink_metadata(&candidate)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            (free
                && !self.jobs.values().any(|job| {
                    job.destination
                        .as_os_str()
                        .eq_ignore_ascii_case(candidate.as_os_str())
                }))
            .then_some(candidate)
        })?;
        let file = tempfile::Builder::new()
            .prefix(".connect-")
            .rand_bytes(24)
            .suffix(".part")
            .tempfile_in(parent)
            .ok()?;
        // Fail before receiving any bytes on filesystems without provenance
        // support. Refresh the mark after writing, before the final rename.
        mark_download(&file)?;
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        let result = json!({ "id": id, "name": destination.file_name()?.to_str()? });
        self.jobs.insert(
            id,
            Job {
                file,
                destination,
                expected: size,
                offset: 0,
                touched: Instant::now(),
            },
        );
        Some(result)
    }

    // Drop the temporary file on every validation or I/O error. Offsets are
    // monotonic and acknowledged only after the bytes have been written.
    fn write(&mut self, id: String, offset: u64, data: String) -> Option<Value> {
        let mut job = self.jobs.remove(&id)?;
        if offset != job.offset || data.is_empty() || data.len() > CHUNK / 3 * 4 {
            return None;
        }
        let bytes = BASE64_STANDARD.decode(data).ok()?;
        let next = offset.checked_add(bytes.len() as u64)?;
        if bytes.is_empty() || bytes.len() > CHUNK || next > job.expected.unwrap_or(LIMIT) {
            return None;
        }
        job.file.write_all(&bytes).ok()?;
        job.offset = next;
        job.touched = Instant::now();
        self.jobs.insert(id, job);
        Some(Value::Bool(true))
    }

    fn finish(&mut self, id: &str, size: Option<u64>, revoked: &AtomicBool) -> Option<Value> {
        let job = self.jobs.remove(id)?;
        if job.expected.is_some_and(|n| n != job.offset)
            || size.is_some_and(|n| n != job.offset)
            || job.file.as_file().metadata().ok()?.len() != job.offset
            || !fs::symlink_metadata(job.file.path())
                .ok()?
                .file_type()
                .is_file()
            || job.file.path().canonicalize().ok()? != job.file.path()
        {
            return None;
        }
        job.file.as_file().sync_all().ok()?;
        mark_download(&job.file)?;
        if revoked.load(Ordering::Acquire) {
            return None;
        }
        // Another process may have created the chosen name since begin().
        job.file.persist_noclobber(job.destination).ok()?;
        Some(Value::Bool(true))
    }
}

#[derive(Default)]
pub struct Downloads {
    session: Mutex<Arc<Batch>>,
    choosing: AtomicBool,
}

#[derive(Default)]
struct Batch {
    revoked: AtomicBool,
    store: Mutex<Store>,
}

impl Batch {
    fn current(&self) -> Option<std::sync::MutexGuard<'_, Store>> {
        let store = self.store.lock().ok()?;
        (!self.revoked.load(Ordering::Acquire)).then_some(store)
    }
}

impl Downloads {
    fn snapshot(&self) -> Option<Arc<Batch>> {
        Some(Arc::clone(&*self.session.lock().ok()?))
    }

    pub fn active(&self) -> bool {
        self.choosing.load(Ordering::Acquire)
            || !self
                .snapshot()
                .is_some_and(|batch| batch.store.try_lock().is_ok_and(|s| s.jobs.is_empty()))
    }

    pub fn clear(&self) {
        // Invalidate immediately even when a worker is syncing to a slow disk.
        // The last outstanding worker drops its retired batch of temporary files.
        let previous = {
            let Ok(mut current) = self.session.lock() else {
                return;
            };
            current.revoked.store(true, Ordering::Release);
            std::mem::take(&mut *current)
        };
        if let Ok(mut s) = previous.store.try_lock() {
            s.jobs.clear();
        }
        drop(previous);
    }

    pub fn expire(&self) {
        if let Some(batch) = self.snapshot() {
            if let Ok(mut s) = batch.store.try_lock() {
                s.jobs.retain(|_, job| job.touched.elapsed() < IDLE);
            }
        }
    }
}

#[cfg(windows)]
fn mark_download(file: &NamedTempFile) -> Option<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    unsafe extern "C" {
        fn connect_same_download(
            original: *mut std::ffi::c_void,
            named: *mut std::ffi::c_void,
        ) -> i32;
    }
    // FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_FLAG_OPEN_REPARSE_POINT.
    let named = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .custom_flags(0x00200000)
        .open(file.path())
        .ok()?;
    if unsafe { connect_same_download(file.as_file().as_raw_handle(), named.as_raw_handle()) } != 1
    {
        return None;
    }
    let mut stream = file.path().as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    fs::write(stream, b"[ZoneTransfer]\r\nZoneId=3\r\n").ok()
}

#[cfg(target_os = "macos")]
fn mark_download(file: &NamedTempFile) -> Option<()> {
    unsafe extern "C" {
        fn connect_mark_download(path: *const std::ffi::c_char) -> i32;
    }
    use std::os::unix::fs::MetadataExt;
    if file.reopen().ok()?.metadata().ok()?.nlink() != 1 {
        return None;
    }
    let name = std::ffi::CString::new(file.path().to_str()?).ok()?;
    (unsafe { connect_mark_download(name.as_ptr()) } == 1).then_some(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn mark_download(_: &NamedTempFile) -> Option<()> {
    Some(())
}

#[cfg(any(windows, target_os = "macos"))]
fn native_picker(owner: usize, name: Option<String>) -> Option<Option<PathBuf>> {
    unsafe extern "C" {
        fn connect_pick_download(
            owner: *mut std::ffi::c_void,
            name: *const u16,
            out: *mut u16,
            capacity: u32,
        ) -> i32;
    }
    let suggestion = name.map(|n| n.encode_utf16().chain([0]).collect::<Vec<_>>());
    let mut buffer = vec![0u16; 32768];
    let status = unsafe {
        connect_pick_download(
            owner as *mut _,
            suggestion.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
        )
    };
    match status {
        0 => Some(None),
        1 => {
            let len = buffer.iter().position(|u| *u == 0)?;
            let path = PathBuf::from(String::from_utf16(&buffer[..len]).ok()?);
            path.is_absolute().then_some(Some(path))
        }
        _ => None,
    }
}

#[cfg(windows)]
fn pick(window: &tauri::WebviewWindow, name: Option<String>) -> Option<Option<PathBuf>> {
    let owner = window.hwnd().ok()?.0 as usize;
    // The blocking pool may already be in another COM apartment.
    std::thread::Builder::new()
        .spawn(move || native_picker(owner, name))
        .ok()?
        .join()
        .ok()?
}

#[cfg(target_os = "macos")]
fn pick(window: &tauri::WebviewWindow, name: Option<String>) -> Option<Option<PathBuf>> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    window
        .run_on_main_thread(move || {
            let _ = send.send(native_picker(0, name));
        })
        .ok()?;
    receive.recv().ok()?
}

#[cfg(not(any(windows, target_os = "macos")))]
fn pick(_: &tauri::WebviewWindow, _: Option<String>) -> Option<Option<PathBuf>> {
    None
}

struct Dialog<'a>(&'a AtomicBool);

impl Drop for Dialog<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Downloads {
    fn dialog(&self) -> Option<Dialog<'_>> {
        self.choosing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Dialog(&self.choosing))
    }
}

pub async fn handle(window: tauri::WebviewWindow, action: Action) -> Option<Value> {
    use tauri::Manager;
    let batch = window.state::<Downloads>().snapshot()?;
    // No locks across dialogs, main-thread calls or awaits. A dialog that
    // outlives logout or navigation cannot create a job for the next page.
    tauri::async_runtime::spawn_blocking(move || {
        let downloads = window.state::<Downloads>();
        let fresh = || {
            !batch.revoked.load(Ordering::Acquire)
                && window.url().is_ok_and(|url| crate::trusted(&url))
                && window
                    .state::<crate::Shell>()
                    .0
                    .lock()
                    .is_ok_and(|s| s.fresh())
        };
        if !fresh() {
            return None;
        }
        match action {
            Action::Write { id, offset, data } => return batch.current()?.write(id, offset, data),
            Action::Finish { id, size } => {
                return batch.current()?.finish(&id, size, &batch.revoked)
            }
            Action::Cancel { id } => {
                batch.current()?.jobs.remove(&id);
                return Some(Value::Bool(true));
            }
            _ => {}
        }

        let config = window.path().app_config_dir().ok()?.join("downloads.json");
        let default = window.path().download_dir().ok();
        let settings = Settings::load(&config);
        if matches!(action, Action::GetSettings {}) {
            return Some(settings.public(default.as_deref()));
        }
        if !window.is_visible().unwrap_or(false) || !window.is_focused().unwrap_or(false) {
            return None;
        }

        match action {
            Action::SetMode { mode } => {
                let _dialog = downloads.dialog()?;
                let directory = if mode == Mode::Custom {
                    let Some(directory) = pick(&window, None)? else {
                        if !fresh() {
                            return None;
                        }
                        return Some(settings.public(default.as_deref()));
                    };
                    if !directory.is_dir() {
                        return None;
                    }
                    Some(directory.canonicalize().ok()?)
                } else {
                    None
                };
                if !fresh() {
                    return None;
                }
                let updated = Settings { mode, directory };
                updated.save(&config, &batch.revoked)?;
                Some(updated.public(default.as_deref()))
            }
            Action::Begin { name, size } => {
                if !valid_name(&name)
                    || size.is_some_and(|s| s > LIMIT)
                    || batch.current()?.jobs.len() >= MAX_ACTIVE
                {
                    return None;
                }
                let folder = settings.directory(default.as_deref()).filter(|p| {
                    automatic(&name)
                        && p.is_absolute()
                        && p.is_dir()
                        && (settings.mode != Mode::Custom
                            || p.canonicalize().is_ok_and(|path| path == *p))
                });
                let path = match folder {
                    Some(folder) => folder.join(name),
                    None => {
                        let _dialog = downloads.dialog()?;
                        let Some(path) = pick(&window, Some(name))? else {
                            return Some(json!({ "cancelled": true }));
                        };
                        path
                    }
                };
                if !fresh() {
                    return None;
                }
                if folder.is_some()
                    && (!window.is_visible().unwrap_or(false)
                        || !window.is_focused().unwrap_or(false))
                {
                    return None;
                }
                batch.current()?.begin(&path, size)
            }
            _ => None,
        }
    })
    .await
    .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(reply: Value) -> String {
        reply["id"].as_str().unwrap().to_string()
    }

    #[test]
    fn requests_never_supply_native_destinations() {
        for request in [
            json!({"type":"getSettings", "path":"private"}),
            json!({"type":"setMode", "mode":"custom", "folder":"elsewhere"}),
            json!({"type":"setMode", "mode":"unknown"}),
            json!({"type":"begin", "name":"file", "url":"https://example.invalid"}),
            json!({"type":"write", "id":"1","offset":-1, "data":"AAAA"}),
            json!({"type":"begin", "name":"file", "size":-1}),
        ] {
            assert!(serde_json::from_value::<Action>(request).is_err());
        }
        for name in [
            "",
            ".",
            "..",
            ".profile",
            "../a",
            "C:\\a.txt",
            "a.txt:stream",
            "COM1.txt",
            "lpt².doc",
            "nul .pdf",
            "x.exe.",
            "foo\n",
            "a\u{202e}txt.exe",
        ] {
            assert!(!valid_name(name), "{name:?}");
        }
        assert!(valid_name("Příloha — файл (1).PDF"));
        assert!(automatic("Příloha — файл (1).PDF"));
        for name in [
            "file",
            "file.lnk",
            "file.Exe",
            "file.txt.CMD",
            "a.app",
            "a.svg",
            "a.js",
        ] {
            assert!(!automatic(name));
        }
    }

    #[test]
    fn settings_persist_only_locally() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("settings/downloads.json");
        assert_eq!(
            Settings::load(&config).public(None),
            json!({"mode":"ask","folder":""})
        );
        let settings = Settings {
            mode: Mode::Custom,
            directory: Some(dir.path().join("Chosen")),
        };
        let revoked = AtomicBool::new(false);
        settings.save(&config, &revoked).unwrap();
        assert_eq!(
            Settings::load(&config).public(None),
            json!({"mode":"custom","folder":"Chosen"})
        );
        Settings::default().save(&config, &revoked).unwrap();
        assert!(Settings::load(&config).directory.is_none());
    }

    #[test]
    fn collisions_are_numbered_and_late_files_are_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let path = dir.path().join("test.pdf");
        fs::write(&path, "original").unwrap();
        let first = store.begin(&path, Some(4)).unwrap();
        let next = store.begin(&path, None).unwrap();
        assert_eq!(first["name"], "test (1).pdf");
        assert_eq!(next["name"], "test (2).pdf");
        let first = id(first);
        let next = id(next);
        store
            .write(first.clone(), 0, BASE64_STANDARD.encode("ab"))
            .unwrap();
        store
            .write(first.clone(), 2, BASE64_STANDARD.encode("cd"))
            .unwrap();
        let destination = dir.path().join("test (1).pdf");
        assert!(!destination.exists());
        let revoked = AtomicBool::new(false);
        store.finish(&first, Some(4), &revoked).unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"abcd");
        let late = dir.path().join("test (2).pdf");
        fs::write(&late, "late").unwrap();
        assert!(store.finish(&next, Some(0), &revoked).is_none());
        assert_eq!(fs::read(&late).unwrap(), b"late");
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn invalid_chunks_lengths_and_abandoned_jobs_leave_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.zip");
        let downloads = Downloads::default();
        let batch = downloads.snapshot().unwrap();
        {
            let mut store = batch.current().unwrap();
            assert!(store.begin(&path, Some(LIMIT + 1)).is_none());
            for (offset, data) in [
                (1, "YQ==".into()),
                (0, "!!".into()),
                (0, "YWE=".into()),
                (0, BASE64_STANDARD.encode(vec![0; CHUNK + 1])),
            ] {
                let job = id(store.begin(&path, Some(1)).unwrap());
                assert!(store.write(job, offset, data).is_none());
                assert!(store.jobs.is_empty());
            }
            let job = id(store.begin(&path, Some(10)).unwrap());
            assert!(store.finish(&job, Some(0), &batch.revoked).is_none());
            let job = id(store.begin(&path, None).unwrap());
            assert!(store.finish(&job, Some(10), &batch.revoked).is_none());
            let job = id(store.begin(&path, None).unwrap());
            store.jobs.get_mut(&job).unwrap().touched -= IDLE;
        }
        downloads.expire();
        assert!(!downloads.active());
        let job = id(batch.current().unwrap().begin(&path, None).unwrap());
        assert!(downloads.active());
        downloads.clear();
        assert!(batch.current().is_none());
        let next = downloads.snapshot().unwrap();
        assert!(next
            .current()
            .unwrap()
            .finish(&job, None, &next.revoked)
            .is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn logout_revokes_even_a_worker_holding_the_file_lock() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = Downloads::default();
        let batch = downloads.snapshot().unwrap();
        let mut writer = batch.current().unwrap();
        let job = id(writer.begin(&dir.path().join("test.zip"), Some(0)).unwrap());
        downloads.clear();
        assert!(batch.revoked.load(Ordering::Acquire));
        assert!(!downloads.active());
        assert!(writer.finish(&job, Some(0), &batch.revoked).is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
