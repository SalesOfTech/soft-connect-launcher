fn main() {
    println!("cargo:rerun-if-changed=native/downloads.c");
    println!("cargo:rerun-if-changed=native/downloads.m");
    println!("cargo:rerun-if-changed=updater.pub");
    println!("cargo:rerun-if-changed=native/notices.m");
    println!("cargo:rerun-if-changed=native/shortcuts.m");
    println!("cargo:rerun-if-changed=native/shortcuts.c");
    println!("cargo:rerun-if-changed=native/pointers.c");
    println!("cargo:rerun-if-changed=native/pointers.h");
    println!("cargo:rerun-if-changed=native/pointers.m");
    let key = include_str!("updater.pub").trim();
    assert!(!key.is_empty() && key.is_ascii());
    if let Ok(configured) = std::env::var("CONNECT_UPDATER_PUBLIC_KEY") {
        assert!(
            configured.trim() == key,
            "The release key does not match the repository"
        );
    }
    println!("cargo:rustc-env=CONNECT_UPDATER_PUBLIC_KEY={key}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("native/downloads.m")
            .file("native/notices.m")
            .file("native/shortcuts.m")
            .file("native/pointers.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("connect_notices");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreServices");
        println!("cargo:rustc-link-lib=framework=UserNotifications");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        cc::Build::new()
            .file("native/downloads.c")
            .file("native/shortcuts.c")
            .file("native/pointers.c")
            .compile("connect_shortcuts");
        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=shell32");
        println!("cargo:rustc-link-lib=uuid");
        println!("cargo:rustc-link-lib=user32");
        println!("cargo:rustc-link-lib=gdi32");
    }
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["desktop_signal", "desktop_feature"]),
    ))
    .expect("Tauri application manifest");
}
