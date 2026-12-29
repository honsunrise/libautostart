# nsh-autostart

Cross-platform launch-at-login (`autostart`) manager module (`nshm`) for [Native Shell](https://nsh.dev) (`0.11.1`).

## Features

- **Linux (XDG Autostart)**: atomic `.desktop` entry persistence under `$XDG_CONFIG_HOME/autostart/<id>.desktop` (falling back to `$HOME/.config/autostart/<id>.desktop`) with FreeDesktop Desktop Entry `Exec` quoting and round-trip parsing.
- **macOS (LaunchAgents)**: atomic XML property list (`.plist`) persistence under `~/Library/LaunchAgents/<id>.plist`.
- **Windows (Registry Run)**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value management with Windows command-line quoting.
- **NSH capability sandbox**: every `Autostart` operation checks `capabilities.application` and rejects ungranted callers with `ERR_ACCESS_DENIED`.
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

## TSX Usage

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

## Rust Usage

```rust
use nsh_autostart::{AutostartStore, LaunchAgentStore};
```

`AutostartStore::with_xdg_config_home(path)` and `LaunchAgentStore::with_dir(path)` allow isolated directory testing without modifying the user's real login configuration.

## Examples

A complete, standalone Native Shell (`0.11.1`) TSX example application lives under [`examples/`](examples/README.md):

- [`examples/launch-at-login`](examples/launch-at-login): Interactive Launch-at-Login Manager demonstrating `Autostart.available`, `Autostart.status`, `Autostart.isEnabled`, `Autostart.enable`, and `Autostart.disable` with live entry path and error reporting.

## Platform Support

| Platform | Backend | Scope |
|---|---|---|
| Linux | XDG Autostart (`.desktop`) | `user` |
| macOS | LaunchAgents (`.plist`) | `user` |
| Windows | `HKCU\...\Run` Registry | `user` |

## Development

This repository uses [devenv](https://devenv.sh/) (native 2.x workflow) with:

- Pinned Rust toolchain in `rust-toolchain.toml` (`1.99.1`, MSRV `1.97`) via `oxalica/rust-overlay`
- Nightly `rustfmt` (`RUSTFMT`) and `taplo` for Rust and TOML formatting
- Native Shell CLI (`nsh 0.11.1`) via [`honsunrise/nsh-nix`](https://github.com/honsunrise/nsh-nix)

Enter the shell or run project commands directly (works identically in CI without direnv):

```sh
# Enter interactive development shell
devenv shell

# Verify tools provided by the environment
devenv shell -- nsh --version

# Format TOML and Rust sources
devenv shell -- taplo format
devenv shell -- cargo fmt --all

# Run the full check suite (taplo, rustfmt, clippy, and tests)
devenv shell rust-check
```

## Verification

```bash
nix-shell -p gcc --run "cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings && cargo test --all-targets"
```
