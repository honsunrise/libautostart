//! Cross-platform launch-at-login (`autostart`) manager module for Native Shell (`nsh-autostart`),
//! backed by [`libautostart`].
//!
//! Supports Linux XDG Autostart (`.config/autostart/<id>.desktop`), macOS LaunchAgents
//! (`~/Library/LaunchAgents/<id>.plist`), and Windows Registry Run keys
//! (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), guarded by `capabilities.application`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub use libautostart::error::{
    AutostartError, ERR_ACCESS_DENIED, ERR_FEATURE_UNAVAILABLE_ON_PLATFORM, io_code,
};
pub use libautostart::macos::{
    LaunchAgentStore, ParsedPlistEntry, format_launch_agent_plist, format_launchctl_service_target,
    parse_launch_agent_plist, parse_launch_agent_plist_bytes, parse_launchctl_disabled_override,
};
pub use libautostart::validate::{
    MAX_ENTRY_FILE_BYTES, atomic_write, resolve_appimage_executable, resolve_executable_with_default,
    validate_args, validate_comment, validate_id, validate_name,
};
pub use libautostart::windows::{
    WINDOWS_RUN_MAX_COMMAND_UTF16_UNITS, WINDOWS_RUN_SUBKEY, WINDOWS_STARTUP_APPROVED_ENABLED_MARK,
    WINDOWS_STARTUP_APPROVED_RUN_SUBKEY, format_windows_command, is_windows_startup_approved,
    prepare_windows_entry, resolve_windows_entry_status,
};
#[cfg(target_os = "linux")]
pub use libautostart::xdg::query_systemd_target_state_via;
pub use libautostart::xdg::{
    AutostartStore, ParsedDesktopEntry, find_systemd_xdg_autostart_generator, format_desktop_entry,
    is_flatpak_sandbox, is_flatpak_sandbox_at, is_linux_sandboxed, is_snap_sandbox, is_snap_sandbox_for,
    is_systemd_xdg_autostart_active, is_systemd_xdg_autostart_active_for, parse_desktop_entry,
    parse_systemd_autostart_target_state,
};
pub use libautostart::{
    ResolvedAutostartConfig, disable_id, error, is_enabled, is_supported, macos, validate, windows, xdg,
};
use nsh_core::element::{JsError, JsObject, System, codes, module};
use serde::{Deserialize, Serialize};

/// Configuration for registering a launch-at-login entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct AutostartConfig {
    /// Reverse-DNS or desktop identifier (`[A-Za-z0-9._-]+`).
    pub id: String,
    /// Display name for the autostart entry.
    pub name: String,
    /// Executable path (defaults to `nsh_core::restart::program_path()` when omitted).
    pub executable: Option<String>,
    /// Command-line arguments passed at login.
    pub args: Option<Vec<String>>,
    /// Launch hidden / backgrounded where supported.
    pub hidden: Option<bool>,
    /// Optional description / comment.
    pub comment: Option<String>,
}

impl From<AutostartConfig> for libautostart::AutostartConfig {
    fn from(value: AutostartConfig) -> Self {
        Self {
            id: value.id,
            name: value.name,
            executable: value.executable,
            args: value.args,
            hidden: value.hidden,
            comment: value.comment,
        }
    }
}

impl From<libautostart::AutostartConfig> for AutostartConfig {
    fn from(value: libautostart::AutostartConfig) -> Self {
        Self {
            id: value.id,
            name: value.name,
            executable: value.executable,
            args: value.args,
            hidden: value.hidden,
            comment: value.comment,
        }
    }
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

impl From<libautostart::AutostartStatus> for AutostartStatus {
    fn from(value: libautostart::AutostartStatus) -> Self {
        Self {
            enabled: value.enabled,
            supported: value.supported,
            scope: value.scope,
            entry_path: value.entry_path,
        }
    }
}

impl From<AutostartStatus> for libautostart::AutostartStatus {
    fn from(value: AutostartStatus) -> Self {
        Self {
            enabled: value.enabled,
            supported: value.supported,
            scope: value.scope,
            entry_path: value.entry_path,
        }
    }
}

/// Converts a [`libautostart::AutostartError`] into an NSH [`JsError`] with stable error codes.
pub fn error_to_js(error: AutostartError) -> JsError {
    match error {
        AutostartError::AccessDenied { message, id } => JsError::access_denied(message, "application", id),
        AutostartError::InvalidInput(message) | AutostartError::Parse(message) => {
            JsError::Type(message).with_code("EINVAL")
        },
        AutostartError::Unavailable(message) => JsError::Error(message).with_code(codes::UNAVAILABLE),
        AutostartError::Io { message, code } => JsError::Error(message).with_code(code),
    }
}

/// Validates an explicit executable path or falls back to `nsh_core::restart::program_path()`.
pub fn resolve_executable(executable: Option<&str>) -> Result<String, AutostartError> {
    libautostart::resolve_executable_with_default(executable, nsh_core::restart::program_path)
}

/// Queries autostart status using the current OS backend.
pub fn query_status(id: &str) -> Result<AutostartStatus, AutostartError> {
    libautostart::query_status(id).map(AutostartStatus::from)
}

/// Enables launch-at-login for `resolved` using the current OS backend.
pub fn enable_resolved(resolved: &ResolvedAutostartConfig) -> Result<AutostartStatus, AutostartError> {
    libautostart::enable_resolved(resolved).map(AutostartStatus::from)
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

/// Launch-at-login management module exposed to NSH JS/TSX apps.
#[module]
pub struct Autostart;

#[module]
impl Autostart {
    /// Returns whether launch-at-login management is supported on this platform.
    pub fn available(sys: System) -> Result<bool, JsError> {
        ensure_application_access(&sys, "", "available").map_err(error_to_js)?;
        Ok(is_supported())
    }

    /// Returns whether autostart is currently enabled for `id`.
    pub fn is_enabled(id: String, sys: System) -> Result<bool, JsError> {
        ensure_application_access(&sys, &id, "isEnabled").map_err(error_to_js)?;
        let status = query_status(&id).map_err(error_to_js)?;
        Ok(status.enabled)
    }

    /// Returns detailed autostart status for `id`.
    pub fn status(id: String, sys: System) -> Result<AutostartStatus, JsError> {
        ensure_application_access(&sys, &id, "status").map_err(error_to_js)?;
        query_status(&id).map_err(error_to_js)
    }

    /// Enables launch-at-login for the given configuration.
    pub fn enable(config: AutostartConfig, sys: System) -> Result<AutostartStatus, JsError> {
        ensure_application_access(&sys, &config.id, "enable").map_err(error_to_js)?;
        let resolved = ResolvedAutostartConfig::from_config_with_default_program(
            config,
            nsh_core::restart::program_path,
        )
        .map_err(error_to_js)?;
        enable_resolved(&resolved).map_err(error_to_js)
    }

    /// Disables launch-at-login for `id` (idempotent if already disabled).
    pub fn disable(id: String, sys: System) -> Result<(), JsError> {
        ensure_application_access(&sys, &id, "disable").map_err(error_to_js)?;
        disable_id(&id).map_err(error_to_js)
    }

    /// Enables or disables launch-at-login according to `enabled`.
    pub fn set_enabled(
        config: AutostartConfig,
        enabled: bool,
        sys: System,
    ) -> Result<AutostartStatus, JsError> {
        ensure_application_access(&sys, &config.id, "setEnabled").map_err(error_to_js)?;
        if enabled {
            let resolved = ResolvedAutostartConfig::from_config_with_default_program(
                config,
                nsh_core::restart::program_path,
            )
            .map_err(error_to_js)?;
            enable_resolved(&resolved).map_err(error_to_js)
        } else {
            disable_id(&config.id).map_err(error_to_js)?;
            query_status(&config.id).map_err(error_to_js)
        }
    }
}

/// Native Shell (`nshm`) entry point exporting `Autostart` under `"nsh-autostart"`.
#[nsh_core::prelude::native_module("nsh-autostart")]
fn native(registry: &mut nsh_core::prelude::Registry) {
    registry.module::<Autostart>();
}
