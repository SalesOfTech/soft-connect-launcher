#![windows_subsystem = "windows"]

// An isolated, unelevated UI. NSIS remains the only installer/uninstaller.
// No app links, command execution, user data or shared Connect sessions.
use base64::{engine::general_purpose::STANDARD, Engine};

#[cfg(windows)]
mod prompt;
#[cfg(any(windows, test))]
mod protocol;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Install,
    Remove,
    Check,
}

fn document(mode: Mode, language: &str) -> String {
    let locale = match language {
        "1049" => "ru",
        "1029" => "cs",
        _ => "en",
    };
    let operation = if mode == Mode::Remove {
        "remove"
    } else {
        "install"
    };
    let html = include_str!("../prompt.html")
        .replace("\r\n", "\n")
        .replace("__LANG__", locale)
        .replace("__MODE__", operation)
        .replace(
            "__LOGO__",
            &STANDARD.encode(include_bytes!("../../../branding/logo.png")),
        );
    #[cfg(feature = "wizard-test")]
    if let Ok(case) = std::env::var("CONNECT_WIZARD_CASE") {
        if matches!(case.as_str(), "install" | "remove" | "native" | "cancel") {
            return html
                .replace(
                    "script-src ",
                    "script-src 'sha256-7wv2aUDx/VN8pOzIov6CZT5Oc/plDh2/KpDtQFct9Fw=' ",
                )
                .replace("<body ", &format!("<body data-scenario=\"{case}\" "))
                .replace(
                    "</body>",
                    &include_str!("../smoke.html").replace("\r\n", "\n"),
                );
        }
    }
    html
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (mode, language) = match args.as_slice() {
        [cmd] if cmd == "--self-test" => (Mode::Check, "1033"),
        [cmd, lang] if cmd == "--install" => (Mode::Install, lang.to_str().unwrap_or_default()),
        [cmd, lang] if cmd == "--remove" => (Mode::Remove, lang.to_str().unwrap_or_default()),
        _ => std::process::exit(22),
    };
    std::process::exit(prompt::show(document(mode, language), mode));
}

#[cfg(all(not(windows), not(test)))]
compile_error!("This helper is only for the Windows NSIS package.");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_packaged_local_content_is_rendered() {
        for mode in [Mode::Install, Mode::Remove, Mode::Check] {
            for (id, lang) in [
                ("1049", "ru"),
                ("1029", "cs"),
                ("1033", "en"),
                ("<script>", "en"),
            ] {
                let html = document(mode, id);
                assert!(html.contains(&format!("lang=\"{lang}\"")));
                assert!(html.contains("default-src 'none'"));
                assert!(html.contains("data:image/png;base64,"));
                assert!(!html.contains("__"));
                assert!(!html.contains("http:") && !html.contains("https:"));
                assert!(html.len() < 2 * 1024 * 1024);
            }
        }
        assert_ne!(
            document(Mode::Install, "1049"),
            document(Mode::Remove, "1049")
        );
    }
}
