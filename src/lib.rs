//! Cross-platform pure-Rust launch-at-login (`autostart`) manager (`libautostart`).
//!
//! Supports Linux XDG Autostart (`.config/autostart/<id>.desktop`), macOS LaunchAgents
//! (`~/Library/LaunchAgents/<id>.plist`), and Windows Registry Run keys
//! (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

#![cfg_attr(not(windows), forbid(unsafe_code))]
#![deny(missing_docs)]

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

mod bplist;
pub mod error;
pub mod macos;
pub mod validate;
pub mod windows;
pub mod xdg;

pub use error::{AutostartError, ERR_ACCESS_DENIED, ERR_FEATURE_UNAVAILABLE_ON_PLATFORM, io_code};
pub use macos::{
    LaunchAgentStore, ParsedPlistEntry, format_launch_agent_plist, format_launchctl_service_target,
    parse_launch_agent_plist, parse_launch_agent_plist_bytes, parse_launchctl_disabled_override,
};
pub use validate::{
    MAX_ENTRY_FILE_BYTES, atomic_write, resolve_appimage_executable, resolve_executable,
    resolve_executable_with_default, validate_args, validate_comment, validate_id, validate_name,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    pub fn from_config(config: impl Into<AutostartConfig>) -> Result<Self, AutostartError> {
        Self::from_config_with_default_program(config, std::env::current_exe)
    }

    /// Validates and resolves defaults from [`AutostartConfig`], resolving an omitted
    /// `executable` using `default_program`.
    pub fn from_config_with_default_program<F>(
        config: impl Into<AutostartConfig>,
        default_program: F,
    ) -> Result<Self, AutostartError>
    where
        F: FnOnce() -> std::io::Result<PathBuf>,
    {
        let config = config.into();
        let id = validate_id(&config.id)?.to_owned();
        let name = validate_name(&config.name)?.to_owned();
        let executable = resolve_executable_with_default(config.executable.as_deref(), default_program)?;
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

/// Returns whether launch-at-login is currently enabled for `id`.
pub fn is_enabled(id: &str) -> Result<bool, AutostartError> {
    Ok(query_status(id)?.enabled)
}

/// Enables launch-at-login for `config` using the current OS backend.
pub fn enable(config: AutostartConfig) -> Result<AutostartStatus, AutostartError> {
    let resolved = ResolvedAutostartConfig::from_config(config)?;
    enable_resolved(&resolved)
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

/// Enables or disables launch-at-login according to `enabled`.
pub fn set_enabled(config: AutostartConfig, enabled: bool) -> Result<AutostartStatus, AutostartError> {
    if enabled {
        enable(config)
    } else {
        disable_id(&config.id)?;
        query_status(&config.id)
    }
}
