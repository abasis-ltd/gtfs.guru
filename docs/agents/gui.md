# Desktop GUI (gtfs_validator_gui)

## Scope

- Tauri-based desktop app wrapping the Rust validator.
- UI and validation run locally; validation happens off the UI thread.

## Prerequisites

- Rust (stable)
- Tauri CLI (`cargo install tauri-cli`)
- On Linux, GTK/WebKit system packages – see `docs/system-dependencies.md`
- Node.js only if frontend tooling is needed

## Development and Build

```bash
cargo tauri dev
```

```bash
cargo tauri build
```

Release artifacts are written under `target/release/bundle/`.

## Windows code signing

On the signing PC, connect SimplySign Desktop and make sure the Abasis Limited
code signing certificate is available in `Cert:\CurrentUser\My`. Install the
Windows SDK for SignTool. If Tauri cannot locate SignTool, set
`TAURI_WINDOWS_SIGNTOOL_PATH` to the full path to `signtool.exe`. From the
repository root, run:

```powershell
Set-Location crates/gtfs_validator_gui
cargo tauri build --config tauri.windows-signing.conf.json --bundles msi,nsis
```

Tauri uses SignTool to sign both installers and the copy of the desktop
executable inside each installer with SHA-256 and Certum RFC 3161 timestamps.
Run `signtool verify /pa /all /tw /v <file>` on each output to check its
Authenticode signature and timestamp.
To ship a separate portable executable, sign the unbundled executable as a
separate step. When the certificate is renewed, update the public thumbprint in
`tauri.windows-signing.conf.json`.

Use the existing `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` for updater artifacts. The GitHub-hosted
Windows release job requires its own access to the Certum signing provider
before it can use this configuration.

## Running inside a Wayland session

On a Linux host with Wayland, WebKitGTK's hardware-accelerated
compositing may fail on startup, and the app exits immediately with:

```text
Gdk-Message: Error 71 (Protocol error) dispatching to Wayland display.
```

Work around it by disabling the DMA-BUF renderer, which falls back to
software compositing:

```bash
WEBKIT_DISABLE_DMABUF_RENDERER=1 ./target/debug/gtfs-guru-desktop
```

This also applies to `cargo tauri dev` (set the variable before the command).