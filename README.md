# libautostart

Cross-platform pure-Rust launch-at-login (`autostart`) manager for Linux XDG Autostart, macOS LaunchAgents, and Windows Registry Run keys, shipped with its [Native Shell](https://nsh.dev) (`0.12.0`) module wrapper (`nsh-autostart`).

Repository: <https://github.com/honsunrise/libautostart>

## Workspace Layout

- Root crate (`libautostart`): Pure-Rust launch-at-login core library (`#![cfg_attr(not(windows), forbid(unsafe_code))]`, `#![deny(missing_docs)]`) with zero `nsh-core`, `nsh-engine`, `nsh-testing`, or `nsh-js` dependencies.
- `crates/nsh-autostart` (`nsh-autostart`): Native Shell (`nshm`) module (`#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`) exposing `Autostart` with `capabilities.application` enforcement and re-exporting all `libautostart` public APIs.
- `crates/nsh-autostart/examples/launch-at-login`: Standalone TSX Launch-at-Login Manager example application verified headless via `nsh-testing`.

## Features

- **Linux (XDG Autostart)**: atomic `.desktop` entry persistence under `$XDG_CONFIG_HOME/autostart/<id>.desktop` (falling back to `$HOME/.config/autostart/<id>.desktop`) with FreeDesktop Desktop Entry `Exec` quoting, `XDG_CONFIG_DIRS` override handling, systemd autostart generator checks, Flatpak/Snap sandbox detection, and round-trip parsing.
- **macOS (LaunchAgents)**: atomic XML property list (`.plist`) persistence under `~/Library/LaunchAgents/<id>.plist`, XML & binary plist (`bplist00`) parsing, and `launchctl` disabled-override handling.
- **Windows (Registry Run)**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value management with Windows command-line quoting, UTF-16 length checks, and `StartupApproved\Run` status inspection.
- **NSH capability sandbox (`nsh-autostart`)**: every `Autostart` operation checks `capabilities.application` and rejects ungranted callers with `ERR_ACCESS_DENIED`.
- **Input validation**: strict identifier validation (`[A-Za-z0-9._-]+`, rejecting path traversal and control characters).

## NSH Capabilities Required

Add `"application": true` to `capabilities` in `nsh.json`:

```json
{
  "capabilities": {
    "application": true
  }
}
```

## Usage

### Pure Rust (`libautostart`)

```rust
use libautostart::{AutostartConfig, AutostartStore, LaunchAgentStore, enable, is_supported, query_status};

if is_supported() {
    let status = enable(AutostartConfig {
        id: "dev.example.tray-helper".to_owned(),
        name: "Tray Helper".to_owned(),
        executable: None,
        args: Some(vec!["--minimized".to_owned()]),
        hidden: Some(true),
        comment: Some("Launch Tray Helper at login".to_owned()),
    })?;
    println!("enabled={} path={:?}", status.enabled, status.entry_path);
}
```

`AutostartStore::with_xdg_config_home(path)` and `LaunchAgentStore::with_dir(path)` allow isolated directory testing without modifying the user's real login configuration.

### Native Shell TSX (`nsh-autostart`)

```tsx
import { Autostart } from "nsh-autostart";

if (Autostart.available()) {
  const status = Autostart.enable({
    id: "dev.nsh.tray-helper",
    name: "NSH Tray Helper",
    args: ["--minimized"],
    hidden: true,
    comment: "Launch NSH Tray Helper at login",
  });
  console.log(status.enabled, status.entryPath);
}
```

## Examples

A complete, standalone Native Shell (`0.12.0`) TSX example application lives under [`crates/nsh-autostart/examples/`](crates/nsh-autostart/examples/README.md):

- [`crates/nsh-autostart/examples/launch-at-login`](crates/nsh-autostart/examples/launch-at-login): Interactive Launch-at-Login Manager demonstrating `Autostart.available`, `Autostart.status`, `Autostart.isEnabled`, `Autostart.enable`, and `Autostart.disable` with live entry path and error reporting.

## Platform Support

| Platform | Backend | Scope |
| --- | --- | --- |
| Linux | XDG Autostart (`.desktop`) | `user` |
| macOS | LaunchAgents (`.plist`) | `user` |
| Windows | `HKCU\...\Run` Registry | `user` |

## Development

This repository uses [devenv](https://devenv.sh/) (native 2.x workflow) with:

- Pinned Rust toolchain in `rust-toolchain.toml` (`1.99.1`, MSRV `1.97`) via `oxalica/rust-overlay`
- Nightly `rustfmt` (`RUSTFMT`) and `taplo` for Rust and TOML formatting
- Native Shell CLI (`nsh 0.12.0`) via [`honsunrise/nsh-nix`](https://github.com/honsunrise/nsh-nix)

Run the workspace verification suite inside `devenv shell`:

```sh
devenv shell -- bash -lc '
  export CARGO_BUILD_JOBS=2
  taplo format --check
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
'
```

Or run the bundled check script:

```sh
devenv shell rust-check
```

## License

Apache-2.0
