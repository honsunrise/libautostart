# nsh-autostart Examples

Standalone [Native Shell (NSH)](https://nsh.dev) (`0.11.1`) TSX application demonstrating cross-platform launch-at-login management with `nsh-autostart`.

| Example | APIs Demonstrated | Capabilities |
| --- | --- | --- |
| [`launch-at-login`](./launch-at-login) | `Autostart.available`, `Autostart.status`, `Autostart.isEnabled`, `Autostart.enable`, `Autostart.disable` | `windows`, `application` |

## Integrating `nsh-autostart` into Your NSH App

Add `nsh-autostart` to your app's `nsh.json`:

```sh
nsh add --path /path/to/libautostart/crates/nsh-autostart
```

Declare `capabilities.application`:

```json
{
  "capabilities": {
    "windows": true,
    "application": true
  },
  "dependencies": {
    "nsh-autostart": {
      "path": "../.."
    }
  }
}
```

## Running the Example

```sh
devenv shell -- nsh run crates/nsh-autostart/examples/launch-at-login
```

## Automated Headless Verification

The example (`App.tsx` and `App.test.tsx`) is verified end-to-end by the integration test suite, which always removes the test autostart entry on exit:

```sh
devenv shell -- cargo test --locked -p nsh-autostart --test examples_e2e
```
