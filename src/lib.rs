//! Cross-platform launch-at-login (`autostart`) manager for Native Shell (`nsh-autostart`).
//!
//! Supports Linux XDG Autostart (`.config/autostart/<id>.desktop`), macOS LaunchAgents
//! (`~/Library/LaunchAgents/<id>.plist`), and Windows Registry Run keys
//! (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), guarded by `capabilities.application`.

#![cfg_attr(not(windows), forbid(unsafe_code))]
#![deny(missing_docs)]

mod bplist;
pub mod error;
pub mod macos;
pub mod validate;
pub mod windows;
pub mod xdg;

pub use error::AutostartError;
pub use macos::{
    LaunchAgentStore, ParsedPlistEntry, format_launch_agent_plist, format_launchctl_service_target,
    parse_launch_agent_plist, parse_launch_agent_plist_bytes, parse_launchctl_disabled_override,
};
use nsh_core::element::{JsError, JsObject, System, module};
use serde::{Deserialize, Serialize};
pub use validate::{
    MAX_ENTRY_FILE_BYTES, atomic_write, resolve_appimage_executable, resolve_executable, validate_args,
    validate_comment, validate_id, validate_name,
};
pub use windows::{
    WINDOWS_RUN_MAX_COMMAND_UTF16_UNITS, WINDOWS_RUN_SUBKEY, WINDOWS_STARTUP_APPROVED_ENABLED_MARK,
    WINDOWS_STARTUP_APPROVED_RUN_SUBKEY, format_windows_command, is_windows_startup_approved,
    prepare_windows_entry, resolve_windows_entry_status,
};
#[cfg(target_os = "linux")]
pub use xdg::query_systemd_target_state_via;
pub use xdg::{
    AutostartStore, ParsedDesktopEntry, find_systemd_xdg_autostart_generator, format_desktop_entry,
    is_flatpak_sandbox, is_flatpak_sandbox_at, is_linux_sandboxed, is_snap_sandbox, is_snap_sandbox_for,
    is_systemd_xdg_autostart_active, is_systemd_xdg_autostart_active_for, parse_desktop_entry,
    parse_systemd_autostart_target_state,
};

/// Configuration for registering a launch-at-login entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct AutostartConfig {
    /// Reverse-DNS or desktop identifier (`[A-Za-z0-9._-]+`).
    pub id: String,
    /// Display name for the autostart entry.
    pub name: String,
    /// Executable path (defaults to `std::env::current_exe()` when omitted).
    pub executable: Option<String>,
    /// Command-line arguments passed at login.
    pub args: Option<Vec<String>>,
    /// Launch hidden / backgrounded where supported.
    pub hidden: Option<bool>,
    /// Optional description / comment.
    pub comment: Option<String>,
}

/// Current autostart registration status for an identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct AutostartStatus {
    /// Whether the autostart entry is currently enabled.
    pub enabled: bool,
    /// Whether autostart management is supported on this platform.
    pub supported: bool,
    /// Scope string (`"user"`).
    pub scope: String,
    /// Backing file path or registry key path when enabled or applicable.
    pub entry_path: Option<String>,
}

fn ensure_application_access(sys: &System, id: &str, op: &str) -> Result<(), AutostartError> {
    if !sys.access.allows_application() {
        return Err(AutostartError::AccessDenied {
            message: format!(
                "nsh-autostart.{op}() is not granted: add `\"application\": true` to capabilities in nsh.json"
            ),
            id: id.to_owned(),
        });
    }
    Ok(())
}

/// Resolved internal autostart parameters (no hidden defaults).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAutostartConfig {
    /// Validated identifier.
    pub id: String,
    /// Validated display name.
    pub name: String,
    /// Resolved executable path.
    pub executable: String,
    /// Validated command-line arguments.
    pub args: Vec<String>,
    /// Hidden flag.
    pub hidden: bool,
    /// Optional validated comment.
    pub comment: Option<String>,
}

impl ResolvedAutostartConfig {
    /// Validates and resolves defaults from external user-facing [`AutostartConfig`].
    pub fn from_config(config: AutostartConfig) -> Result<Self, AutostartError> {
        let id = validate_id(&config.id)?.to_owned();
        let name = validate_name(&config.name)?.to_owned();
        let executable = resolve_executable(config.executable.as_deref())?;
        let args = config.args.unwrap_or_default();
        validate_args(&args)?;
        let hidden = config.hidden.unwrap_or(false);
        let comment = validate_comment(config.comment.as_deref())?.map(str::to_owned);
        Ok(Self {
            id,
            name,
            executable,
            args,
            hidden,
            comment,
        })
    }
}

/// Returns whether launch-at-login management is supported on the current OS and environment.
pub fn is_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        AutostartStore::from_env().is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        LaunchAgentStore::from_home().is_ok()
    }
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Queries autostart status using the current OS backend.
pub fn query_status(id: &str) -> Result<AutostartStatus, AutostartError> {
    let valid_id = validate_id(id)?;
    #[cfg(target_os = "linux")]
    {
        let store = AutostartStore::from_env()?;
        let entry = store.read_entry(valid_id)?;
        let (enabled, entry_path) = match entry {
            Some((path, parsed)) => (parsed.is_enabled_in_current_env(), path.to_str().map(str::to_owned)),
            None => (false, None),
        };
        Ok(AutostartStatus {
            enabled,
            supported: true,
            scope: "user".to_owned(),
            entry_path,
        })
    }
    #[cfg(target_os = "macos")]
    {
        let store = LaunchAgentStore::from_home()?;
        let entry = store.read_entry(valid_id)?;
        let (enabled, entry_path) = match entry {
            Some((path, parsed)) => {
                let launchd_disabled = macos::query_launchd_disabled_override(&parsed.label);
                (
                    parsed.is_enabled_with_override(launchd_disabled),
                    path.to_str().map(str::to_owned),
                )
            },
            None => (false, None),
        };
        Ok(AutostartStatus {
            enabled,
            supported: true,
            scope: "user".to_owned(),
            entry_path,
        })
    }
    #[cfg(target_os = "windows")]
    {
        let (has_run_entry, enabled) = windows::registry::query_status(valid_id)?;
        let entry_path =
            has_run_entry.then(|| format!("HKCU\\{}\\{}", windows::WINDOWS_RUN_SUBKEY, valid_id));
        Ok(AutostartStatus {
            enabled,
            supported: true,
            scope: "user".to_owned(),
            entry_path,
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = valid_id;
        Err(AutostartError::Unavailable(
            "autostart is not supported on this platform".to_owned(),
        ))
    }
}

/// Enables launch-at-login for `resolved` using the current OS backend.
pub fn enable_resolved(resolved: &ResolvedAutostartConfig) -> Result<AutostartStatus, AutostartError> {
    #[cfg(target_os = "linux")]
    {
        let store = AutostartStore::from_env()?;
        store.enable(
            &resolved.id,
            &resolved.name,
            &resolved.executable,
            &resolved.args,
            resolved.hidden,
            resolved.comment.as_deref(),
        )?;
        query_status(&resolved.id)
    }
    #[cfg(target_os = "macos")]
    {
        let store = LaunchAgentStore::from_home()?;
        store.enable(&resolved.id, &resolved.executable, &resolved.args, resolved.hidden)?;
        if macos::query_launchd_disabled_override(&resolved.id) == Some(true) {
            macos::enable_launchd_service(&resolved.id)?;
        }
        query_status(&resolved.id)
    }
    #[cfg(target_os = "windows")]
    {
        windows::registry::enable(&resolved.id, &resolved.executable, &resolved.args)?;
        query_status(&resolved.id)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = resolved;
        Err(AutostartError::Unavailable(
            "autostart is not supported on this platform".to_owned(),
        ))
    }
}

/// Disables launch-at-login for `id` using the current OS backend.
pub fn disable_id(id: &str) -> Result<(), AutostartError> {
    let valid_id = validate_id(id)?;
    #[cfg(target_os = "linux")]
    {
        let store = AutostartStore::from_env()?;
        store.disable(valid_id)
    }
    #[cfg(target_os = "macos")]
    {
        let store = LaunchAgentStore::from_home()?;
        store.disable(valid_id)
    }
    #[cfg(target_os = "windows")]
    {
        windows::registry::disable(valid_id)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = valid_id;
        Err(AutostartError::Unavailable(
            "autostart is not supported on this platform".to_owned(),
        ))
    }
}

/// Launch-at-login management module exposed to NSH JS/TSX apps.
#[module]
pub struct Autostart;

#[module]
impl Autostart {
    /// Returns whether launch-at-login management is supported on this platform.
    pub fn available(sys: System) -> Result<bool, JsError> {
        ensure_application_access(&sys, "", "available").map_err(JsError::from)?;
        Ok(is_supported())
    }

    /// Returns whether autostart is currently enabled for `id`.
    pub fn is_enabled(id: String, sys: System) -> Result<bool, JsError> {
        ensure_application_access(&sys, &id, "isEnabled").map_err(JsError::from)?;
        let status = query_status(&id).map_err(JsError::from)?;
        Ok(status.enabled)
    }

    /// Returns detailed autostart status for `id`.
    pub fn status(id: String, sys: System) -> Result<AutostartStatus, JsError> {
        ensure_application_access(&sys, &id, "status").map_err(JsError::from)?;
        query_status(&id).map_err(JsError::from)
    }

    /// Enables launch-at-login for the given configuration.
    pub fn enable(config: AutostartConfig, sys: System) -> Result<AutostartStatus, JsError> {
        ensure_application_access(&sys, &config.id, "enable").map_err(JsError::from)?;
        let resolved = ResolvedAutostartConfig::from_config(config).map_err(JsError::from)?;
        enable_resolved(&resolved).map_err(JsError::from)
    }

    /// Disables launch-at-login for `id` (idempotent if already disabled).
    pub fn disable(id: String, sys: System) -> Result<(), JsError> {
        ensure_application_access(&sys, &id, "disable").map_err(JsError::from)?;
        disable_id(&id).map_err(JsError::from)
    }

    /// Enables or disables launch-at-login according to `enabled`.
    pub fn set_enabled(
        config: AutostartConfig,
        enabled: bool,
        sys: System,
    ) -> Result<AutostartStatus, JsError> {
        ensure_application_access(&sys, &config.id, "setEnabled").map_err(JsError::from)?;
        if enabled {
            let resolved = ResolvedAutostartConfig::from_config(config).map_err(JsError::from)?;
            enable_resolved(&resolved).map_err(JsError::from)
        } else {
            disable_id(&config.id).map_err(JsError::from)?;
            query_status(&config.id).map_err(JsError::from)
        }
    }
}

/// Native Shell (`nshm`) entry point exporting `Autostart` under `"nsh-autostart"`.
#[nsh_core::prelude::native_module("nsh-autostart")]
fn native(registry: &mut nsh_core::prelude::Registry) {
    registry.module::<Autostart>();
}
