//! Optional, display-only staff pointers. All platform UI lives on the
//! main thread, with no webview, navigation, input events or IPC surface.
use serde::Deserialize;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overlay {
    active: bool,
    session: String,
    width: u32,
    height: u32,
    cursors: Vec<Cursor>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    id: String,
    name: String,
    x: f64,
    y: f64,
}

// Matches SoftConnectPointer in native/pointers.h. Platform code never
// receives identifiers and treats the name as a bounded literal string.
#[cfg(any(windows, target_os = "macos", test))]
#[repr(C)]
struct NativePointer {
    x: f64,
    y: f64,
    color: u32,
    label: [u16; 129],
}

fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

impl Overlay {
    fn valid(&self) -> bool {
        identifier(&self.session)
            && (1..=32768).contains(&self.width)
            && (1..=32768).contains(&self.height)
            && self.cursors.len() <= 24
            && (self.active || self.cursors.is_empty())
            && self.cursors.iter().enumerate().all(|(i, point)| {
                identifier(&point.id)
                    && self.cursors[..i].iter().all(|other| other.id != point.id)
                    && point.name.chars().count() <= 64
                    && !point.name.chars().any(|c| {
                        c.is_control()
                            || matches!(c,
                        '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
                    && (0.0..=1.0).contains(&point.x)
                    && (0.0..=1.0).contains(&point.y)
            })
    }
}

#[cfg(any(windows, target_os = "macos", test))]
impl From<&Cursor> for NativePointer {
    fn from(point: &Cursor) -> Self {
        const COLORS: [u32; 6] = [0x185ac6, 0x7550bc, 0x08776f, 0xa54261, 0x9c5315, 0x356e9b];
        let index = point
            .id
            .bytes()
            .fold(0usize, |n, b| (n * 31 + b as usize) % COLORS.len());
        let mut label = [0; 129];
        for (slot, unit) in label.iter_mut().zip(point.name.encode_utf16()) {
            *slot = unit;
        }
        Self {
            x: point.x,
            y: point.y,
            color: COLORS[index],
            label,
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", link(name = "CoreGraphics", kind = "framework"))]
unsafe extern "C" {
    fn soft_connect_pointers_render(
        width: u32,
        height: u32,
        points: *const NativePointer,
        count: usize,
    ) -> i32;
    fn soft_connect_pointers_clear();
}

fn hide() {
    #[cfg(any(windows, target_os = "macos"))]
    // SAFETY: invoked on the application thread, including after a page change.
    unsafe {
        soft_connect_pointers_clear()
    };
}

fn display(frame: &Overlay) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let points: Vec<_> = frame.cursors.iter().map(NativePointer::from).collect();
        // SAFETY: platform code synchronously copies the validated fixed-size
        // array (0..=24 entries). No pointers escape the UI-thread call.
        unsafe {
            soft_connect_pointers_render(frame.width, frame.height, points.as_ptr(), points.len())
                != 0
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = frame;
        false
    }
}

struct Session {
    key: String,
    size: (u32, u32),
    last: Option<Instant>,
}

impl Session {
    fn close(&mut self) {
        hide();
        self.last = None;
    }

    fn update(&mut self, frame: Overlay, now: Instant) -> bool {
        if let Some(last) = self.last {
            // The native timer hides stale windows even if JS goes away.
            if now.duration_since(last) >= Duration::from_millis(2500) {
                self.close();
            }
        }
        if !frame.active {
            if frame.session == self.key {
                self.close();
            }
            return true;
        }
        if let Some(last) = self.last {
            if self.key != frame.session || self.size != (frame.width, frame.height) {
                return false;
            }
            if now.duration_since(last) < Duration::from_millis(60) {
                return true;
            }
        } else if frame.session == self.key || !frame.cursors.is_empty() {
            // A new grant always starts with a fresh id and an empty frame.
            return false;
        }
        if !display(&frame) {
            self.close();
            return false;
        }
        self.key = frame.session;
        self.size = (frame.width, frame.height);
        self.last = Some(now);
        true
    }
}

thread_local! {
    static SESSION: RefCell<Session> = const { RefCell::new(Session { key: String::new(), size: (0, 0), last: None }) };
}

// Invalidate in-flight commands before scheduling teardown at navigation.
static PAGE: AtomicU64 = AtomicU64::new(0);

pub fn clear(app: &tauri::AppHandle) {
    PAGE.fetch_add(1, Ordering::SeqCst);
    let _ = app.run_on_main_thread(|| SESSION.with_borrow_mut(Session::close));
}

pub fn handle(window: &tauri::WebviewWindow, payload: Overlay) -> bool {
    let page = PAGE.load(Ordering::SeqCst);
    if window.label() != "main" || !payload.valid() {
        return false;
    }
    let start = Instant::now();
    let (send, receive) = mpsc::sync_channel(1);
    let scheduled = window.run_on_main_thread(move || {
        let result = PAGE.load(Ordering::SeqCst) == page
            && start.elapsed() < Duration::from_millis(500)
            && SESSION.with_borrow_mut(|state| state.update(payload, Instant::now()));
        if send.send(result).is_err() && result {
            SESSION.with_borrow_mut(Session::close);
        }
    });
    scheduled.is_ok()
        && receive
            .recv_timeout(Duration::from_millis(650))
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maximum_non_bmp_name_is_terminated_and_keeps_its_last_character() {
        let point = Cursor {
            id: "PA_50".into(),
            name: "🕐".repeat(64),
            x: 0.6,
            y: 1.0,
        };
        let native = NativePointer::from(&point);
        assert_eq!(native.label[128], 0);
        assert_eq!(
            String::from_utf16(&native.label[..128]).unwrap(),
            point.name
        );
    }

    #[test]
    fn bounded_pointer_data_only() {
        let point = json!({"id":"PA_45", "name":"Iva", "x":0.0, "y":1.0});
        let mut payload = json!({"active":true, "session":"offer-1", "width":1920, "height":1080, "cursors":[point]});
        let valid = |v| serde_json::from_value::<Overlay>(v).is_ok_and(|p| p.valid());
        assert!(valid(payload.clone()));
        let mut repeated = payload.clone();
        repeated["cursors"] = json!([point.clone(), point.clone()]);
        assert!(!valid(repeated));
        for (key, value) in [
            ("id", json!("")),
            ("name", json!("x".repeat(65))),
            ("x", json!(1.1)),
            ("y", json!(-0.2)),
            ("click", json!(true)),
        ] {
            let mut invalid = payload.clone();
            invalid["cursors"][0][key] = value;
            assert!(!valid(invalid));
        }
        payload["session"] = json!("../../bad");
        assert!(!valid(payload));
    }
}
