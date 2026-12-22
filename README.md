# SOFT.Connect Launcher

The Windows and macOS shell loads the hosted SOFT.Connect interface in a system WebView. A SOFT.Connect staff account is required to use the service. This repository contains the native shell, local setup and offline documents, branding, and tests.

## What the shell does

- Hosts a custom window frame, Windows Jump List, macOS Dock menu and native full screen. On a Mac use the green button or Control + Command + F.
- Integrates notifications, incoming calls, launch at sign-in, and optional pointer overlays while presenting.
- Supports app banners independently of system notifications. Calls still respect the operating system's notification settings.
- Saves files using a native dialog or a user-selected download folder. A transfer uses a short-lived handle and sequential chunks. The site cannot select a filesystem path or read files from the folder.
- Accepts allowlisted `softconnect://` routes from the browser. The optional one-time identifier only matches a tab to the navigation and never signs anyone in.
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

## Trust boundary

The native interface accepts specific operations from the main window on approved HTTPS origins. The client version is compatibility metadata. Authorization remains with the service. Please keep personal data, credentials, and session information out of public issues and logs.
