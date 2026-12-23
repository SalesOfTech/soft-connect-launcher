# SOFT.Connect Launcher

The Windows and macOS shell loads the hosted SOFT.Connect interface in a system WebView. A SOFT.Connect staff account is required to use the service. This repository contains the native shell, local setup and offline documents, branding, and tests.

## What the shell does

- Hosts a custom window frame, Windows Jump List, macOS Dock menu and native full screen. On a Mac use the green button or Control + Command + F. The launcher remembers the borderless window frame before entering full screen and restores lost height on exit if the display is unchanged.
- Integrates notifications, incoming calls, launch at sign-in, and optional pointer overlays while presenting.
- Checks the Windows sender with the same identity used for delivery. A missing settings row can be created by the first system toast. Explicit Windows and organization restrictions remain in effect.
- Holds only the latest link or menu selection in memory while navigation is blocked, for up to 30 seconds. Signing out clears a pending selection.
- Supports app banners independently of system notifications. Calls still respect the operating system's notification settings.
- Starting with 0.1.14, the shell advertises supportsNoticePreview for inbox alerts. An optional plain-text title (90 characters) and excerpt (180 characters) appear in the system notification or Connect banner. Without them the shell shows a generic message. System notifications may appear on the lock screen and in OS history. The shell keeps only an opaque activation key and its target in memory for click handling.
- On Windows, setup and updates register the per-user sender even when shortcuts are skipped. Uninstall removes this installation's registration and leaves the user's notification choices alone. The Windows preview checks the foreground window, including keyboard focus inside WebView2.
- Lets the active user test the selected notification style in a focused window. Tests use a fixed local message or a localized example, have no inbox identifier and never open a link.
- Saves files using a native dialog or a user-selected download folder. A transfer uses a short-lived handle and sequential chunks. The site cannot select a filesystem path or read files from the folder.
- On Windows, the main WebView keeps browser file drag and drop enabled so that files deliberately dropped into the hosted composers can be attached through their normal upload flow.
- Accepts allowlisted `softconnect://` routes from the browser. The optional one-time identifier only matches a tab to the navigation and never signs anyone in.
- Remembers which of the two Connect domains last reported an active staff session for this OS user, including after sign-out. Normal launches and launch at sign-in reuse that domain. A supported link takes priority on a cold start. A running window keeps its current domain. Only the domain choice is saved, with no account, path or credentials. Each domain keeps its own tabs and notification preferences.
- On macOS, if the first navigation has not loaded a document within 15 seconds, Connect retries the chosen domain once. If the interface still has not reported its status after 35 seconds, the focused window offers a retry and one of three diagnostic codes (`M-START`, `M-LOAD`, `M-UI`). Existing profiles and preferences are preserved. The tray's Reconnect action also recovers an initial `about:blank` page.
- Exposes the shell version and platform to approved Connect origins. Web features can check individual methods before enabling controls.
- Checks update packages against the embedded verification key and the signed version. Only install updates distributed through Connect. Workflow artifacts are untrusted build outputs.
- Keeps update checks and package downloads on the Connect domain used to sign in. Clients older than 0.1.6 on the European domain need a one-time installer update from notification settings in the browser.

## Development

Use the Rust and Node versions pinned in [the workflow](.github/workflows/launcher.yml) and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform. On macOS or Windows, run these commands from the desktop directory.

```sh
node --test tests/bridge.test.mjs
npx --yes @tauri-apps/cli@2.13.1 icon branding/logo.png -o src-tauri/icons
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/installer/Cargo.toml
```

The manual build workflow supports separate platform targets. Packaging requires the reviewed revision of main. It has read-only repository permissions and no release signing credentials.

If GitHub cannot allocate a macOS 15 Apple Silicon runner, select `macos-arm64-26` to run the same checks and package just that target on macOS 26. The default matrix still builds each architecture once.

The workflow also opens temporary native windows in an interactive desktop session with one display. It checks the frame controls, a silent local banner and the click-through presentation pointers without signing in. To include the window checks in a local Cargo test run, set `CONNECT_NATIVE_WINDOW_TEST=1`. The test executable uses only bundled pages and has no access to the staff site.

For startup diagnostics, run the manual workflow in `ci` mode with `startup_probe=true` and a macOS target. After the ordinary local tests, a separate debug application run opens the public login page through the real native webview. It succeeds only when the hosted SPA sends its anonymous status signal. No account is supplied to the runner, and raw navigation logs are discarded.

### Windows setup

The Windows package uses a local WebView2 window for a clean, per-user installation and for removal that keeps the profile. NSIS still owns directory validation, progress, registration and removal. Choose the folder or advanced options to use the standard wizard. Existing installations, elevated runs, high contrast, missing WebView2 and recovery paths use the standard wizard. Unattended updates skip the window.

The packaging workflow runs [build.ps1](desktop/src-tauri/installer/build.ps1) with the x64 Rust target and the MSVC x86 tools, then passes both the generated template and the hooks to Tauri. A local build without this step uses the stock installer. Review [the pinned template](desktop/src-tauri/installer/template.mjs) when changing the CLI. The interactive test helper and adapter live in separate build directories and never ship. A disposable runner checks the actual package in silent mode and verifies that the synthetic profiles survive removal.

## Trust boundary

The native interface accepts specific operations from the main window on approved HTTPS origins. The client version is compatibility metadata. Authorization remains with the service. Please keep personal data, credentials, and session information out of public issues and logs.
