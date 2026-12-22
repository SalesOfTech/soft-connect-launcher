// The page can approve exactly one operation. Only the installer can report
// completion. It never accepts a path, command line or executable from HTML.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Loading,
    Choice,
    Working,
    Finishing,
    Done,
    Closed,
}

impl Phase {
    pub fn from_page(&mut self, message: &str, install: bool) -> Option<&'static str> {
        use Phase::*;
        let (next, reply) = match (*self, message) {
            (Loading, "ready") => (Choice, "ready"),
            (Choice, "proceed") => (Working, "proceed"),
            (Choice, "cancel") => (Closed, "cancel"),
            (Choice, "native") => (Closed, "native"),
            (Finishing, "shown") => (Done, "shown"),
            (Done, "close") => (Closed, "close"),
            (Done, "launch") if install => (Closed, "launch"),
            _ => return None,
        };
        *self = next;
        Some(reply)
    }

    pub fn accept_status(&mut self, message: &str) -> bool {
        if *self != Self::Working {
            return false;
        }
        if message == "done" {
            *self = Self::Finishing;
            return true;
        }
        message
            .strip_prefix("progress ")
            .is_some_and(|s| (1..=2).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit()))
    }

    pub fn dismiss(self) -> Option<&'static str> {
        match self {
            Self::Choice => Some("cancel"),
            Self::Done => Some("close"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Phase;

    #[test]
    fn only_a_confirmed_finished_install_can_launch() {
        for install in [true, false] {
            let mut phase = Phase::Loading;
            assert_eq!(phase.from_page("proceed", install), None);
            assert!(!phase.accept_status("done"));
            assert_eq!(phase.from_page("ready", install), Some("ready"));
            assert_eq!(phase.dismiss(), Some("cancel"));
            assert_eq!(phase.from_page("proceed", install), Some("proceed"));
            for message in [
                "ready", "proceed", "done", "cancel", "native", "close", "shown", "launch",
            ] {
                assert_eq!(phase.from_page(message, install), None);
            }
            assert_eq!(phase.dismiss(), None);
            for status in [
                "progress -1",
                "progress 100",
                "progress +1",
                "progress ",
                "done ",
                "launch",
            ] {
                assert!(!phase.accept_status(status));
            }
            assert!(phase.accept_status("progress 0"));
            assert!(phase.accept_status("progress 99"));
            assert!(phase.accept_status("done"));
            assert!(!phase.accept_status("done"));
            assert_eq!(phase.from_page("launch", install), None);
            assert_eq!(phase.from_page("shown", install), Some("shown"));
            assert_eq!(phase.dismiss(), Some("close"));
            assert_eq!(
                phase.from_page("launch", install),
                install.then_some("launch")
            );
            if !install {
                assert_eq!(phase.from_page("close", install), Some("close"));
            }
            assert_eq!(phase, Phase::Closed);
        }
    }

    #[test]
    fn early_exit_cannot_resume_setup() {
        for answer in ["native", "cancel"] {
            let mut phase = Phase::Choice;
            assert_eq!(phase.from_page(answer, true), Some(answer));
            assert_eq!(phase.from_page("proceed", true), None);
            assert!(!phase.accept_status("done"));
        }
    }
}
