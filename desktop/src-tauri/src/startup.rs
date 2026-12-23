//! Recover the first macOS navigation without erasing any WebKit profile data.
//! The watchdog is retired permanently as soon as the web app reports status.
use std::{sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager, WebviewWindow};

const RETRY_AFTER: Duration = Duration::from_secs(15);
const DIAGNOSE_AFTER_RETRY: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    #[default]
    Initial,
    Loading,
    Document,
    Ready,
}

#[derive(Default)]
struct Progress {
    phase: Phase,
    retried: bool,
    timed_out: bool,
    prompted: bool,
}

impl Progress {
    fn advance(&mut self, phase: Phase) {
        self.phase = self.phase.max(phase);
    }

    fn take_retry(&mut self) -> bool {
        // Once the document has loaded, refreshing automatically could erase
        // input on the sign-in form if the bridge has not yet responded.
        if self.phase >= Phase::Document || self.retried {
            return false;
        }
        self.retried = true;
        true
    }

    fn take_diagnostic(&mut self) -> Option<&'static str> {
        if !self.timed_out || self.prompted || self.phase == Phase::Ready {
            return None;
        }
        self.prompted = true;
        Some(match self.phase {
            Phase::Initial => "M-START",
            Phase::Loading => "M-LOAD",
            Phase::Document => "M-UI",
            Phase::Ready => unreachable!(),
        })
    }
}

pub(super) struct Startup {
    home: &'static str,
    progress: Mutex<Progress>,
}

impl Startup {
    pub fn new(home: &'static str) -> Self {
        Self {
            home,
            progress: Mutex::new(Progress::default()),
        }
    }

    pub fn loading(&self) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.advance(Phase::Loading);
        }
    }

    pub fn document(&self) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.advance(Phase::Document);
        }
    }

    pub fn ready(&self) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.advance(Phase::Ready);
        }
    }
}

pub(super) fn reconnect(window: &WebviewWindow) {
    let app = window.app_handle();
    let startup = app.state::<Startup>();
    let have_document = startup.progress.lock().is_ok_and(|progress| progress.phase >= Phase::Document);
    if have_document && window.url().is_ok_and(|url| crate::trusted(&url)) {
        let _ = window.reload();
    } else if let Ok(home) = startup.home.parse() {
        // Reloading about:blank cannot recover a failed initial navigation.
        let _ = window.navigate(home);
    }
}

pub(super) fn prompt_if_needed(window: &WebviewWindow) {
    if crate::frame::foreground(window) != Some(true) {
        return;
    }
    let app = window.app_handle();
    let startup = app.state::<Startup>();
    let code = startup.progress.lock().ok().and_then(|mut progress| progress.take_diagnostic());
    let Some(code) = code else { return };
    let lang = app.state::<crate::Shell>().0.lock().map(|session| session.lang).unwrap_or("ru");
    let message = crate::label(lang, "startupError").replace("{code}", code);
    eprintln!("SOFT.Connect startup diagnostic: {code}");
    if crate::offer::confirm(&message, crate::label(lang, "later"), crate::label(lang, "retry"))
        && startup.progress.lock().is_ok_and(|progress| progress.phase != Phase::Ready)
    {
        reconnect(window);
    }
}

pub(super) fn watch(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(RETRY_AFTER);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let startup = handle.state::<Startup>();
            let Some(window) = handle.get_webview_window("main") else { return };
            if startup.progress.lock().is_ok_and(|mut progress| progress.take_retry()) {
                // Retry the same origin chosen at launch, not another account.
                if let Ok(home) = startup.home.parse() {
                    let _ = window.navigate(home);
                }
            }
        });
        std::thread::sleep(DIAGNOSE_AFTER_RETRY);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Ok(mut progress) = handle.state::<Startup>().progress.lock() {
                progress.timed_out = true;
            }
            if let Some(window) = handle.get_webview_window("main") {
                prompt_if_needed(&window);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_navigation_retries_once_and_diagnoses_the_last_known_phase() {
        let mut progress = Progress::default();
        assert!(progress.take_retry());
        assert!(!progress.take_retry());
        assert_eq!(progress.take_diagnostic(), None);
        progress.advance(Phase::Loading);
        progress.timed_out = true;
        assert_eq!(progress.take_diagnostic(), Some("M-LOAD"));
        assert_eq!(progress.take_diagnostic(), None);
    }

    #[test]
    fn a_loaded_document_is_never_reloaded_automatically() {
        let mut progress = Progress::default();
        progress.advance(Phase::Document);
        assert!(!progress.take_retry());
        progress.timed_out = true;
        assert_eq!(progress.take_diagnostic(), Some("M-UI"));
    }

    #[test]
    fn successful_start_retires_the_watchdog_even_after_another_navigation() {
        let mut progress = Progress::default();
        progress.advance(Phase::Ready);
        progress.advance(Phase::Loading);
        progress.timed_out = true;
        assert!(!progress.take_retry());
        assert_eq!(progress.take_diagnostic(), None);
    }
}
