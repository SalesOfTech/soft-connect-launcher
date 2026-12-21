#![windows_subsystem = "windows"]

// A one-shot, unelevated prompt. NSIS remains the only installer/uninstaller.
// No app links, command execution, user data or shared Connect sessions.
use base64::{engine::general_purpose::STANDARD, Engine};

#[cfg(windows)]
mod prompt;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Install,
    Remove,
    Check,
}

fn document(mode: Mode, language: &str) -> String {
    let (locale, title, description, minimize, close, next) = match (language, mode == Mode::Remove)
    {
        ("1049", false) => (
            "ru",
            "Ожидание установки…",
            "Далее можно выбрать папку для SOFT.Connect.",
            "Свернуть",
            "Закрыть",
            "Продолжить",
        ),
        ("1049", true) => (
            "ru",
            "Удаление SOFT.Connect",
            "Далее можно выбрать, сохранить ли данные приложения.",
            "Свернуть",
            "Закрыть",
            "Продолжить",
        ),
        ("1029", false) => (
            "cs",
            "Čekání na instalaci…",
            "V dalším kroku vyberete složku pro SOFT.Connect.",
            "Minimalizovat",
            "Zavřít",
            "Pokračovat",
        ),
        ("1029", true) => (
            "cs",
            "Odinstalace SOFT.Connect",
            "V dalším kroku si vyberete, zda zachovat data aplikace.",
            "Minimalizovat",
            "Zavřít",
            "Pokračovat",
        ),
        (_, false) => (
            "en",
            "Waiting for installation…",
            "Choose the folder for SOFT.Connect in the next step.",
            "Minimize",
            "Close",
            "Continue",
        ),
        (_, true) => (
            "en",
            "Remove SOFT.Connect",
            "Choose whether to keep your app data in the next step.",
            "Minimize",
            "Close",
            "Continue",
        ),
    };
    include_str!("../prompt.html")
        .replace("\r\n", "\n")
        .replace("__LANG__", locale)
        .replace("__TITLE__", title)
        .replace("__DESCRIPTION__", description)
        .replace("__MINIMIZE__", minimize)
        .replace("__CLOSE__", close)
        .replace("__NEXT__", next)
        .replace(
            "__LOGO__",
            &STANDARD.encode(include_bytes!("../../../branding/logo.png")),
        )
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
    std::process::exit(prompt::show(document(mode, language), mode == Mode::Check));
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
