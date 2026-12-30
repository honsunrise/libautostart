//! FreeDesktop XDG Autostart (`.config/autostart/<id>.desktop`) store, formatter, and parser.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::AutostartError;
use crate::validate::{
    atomic_write, decode_entry_utf8, read_regular_file_bytes, validate_args, validate_comment,
    validate_entry_filename, validate_id, validate_name,
};

/// Parsed representation of a `.desktop` autostart entry on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDesktopEntry {
    /// `Name=` value.
    pub name: String,
    /// Decoded `Exec=` executable and arguments.
    pub exec_args: Vec<String>,
    /// Launch-hidden hint (`X-NSH-Hidden=`, `false` when absent).
    pub hidden: bool,
    /// Static enabled state from file keys (`!Hidden && X-GNOME-Autostart-enabled`).
    pub enabled: bool,
    /// Optional `Comment=` value.
    pub comment: Option<String>,
    /// Optional `TryExec=` path or program name.
    pub try_exec: Option<String>,
    /// `OnlyShowIn=` desktop environment list (`None` when omitted; `Some(vec![])` when explicitly empty).
    pub only_show_in: Option<Vec<String>>,
    /// `NotShowIn=` desktop environment list (empty when absent).
    pub not_show_in: Vec<String>,
    /// `DBusActivatable=` boolean (`false` when absent).
    pub dbus_activatable: bool,
    /// `X-systemd-skip=` boolean (`false` when absent).
    pub systemd_skip: bool,
    /// Optional `X-GNOME-Autostart-Phase=` value (`None` when absent).
    pub gnome_autostart_phase: Option<String>,
}

impl ParsedDesktopEntry {
    /// Evaluates whether this desktop entry would autostart given `current_desktops`
    /// (parsed from `XDG_CURRENT_DESKTOP`) and `path_env` (from `PATH`) under a generic
    /// non-systemd desktop autostart implementation.
    pub fn is_enabled_for(&self, current_desktops: &[&str], path_env: Option<&OsStr>) -> bool {
        self.is_enabled_for_session(current_desktops, path_env, false)
    }

    /// Evaluates whether this desktop entry would autostart given `current_desktops`
    /// (parsed from `XDG_CURRENT_DESKTOP`), `path_env` (from `PATH`), and whether
    /// `systemd-xdg-autostart-generator` manages XDG autostart in the session.
    pub fn is_enabled_for_session(
        &self,
        current_desktops: &[&str],
        path_env: Option<&OsStr>,
        systemd_xdg_autostart: bool,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        if systemd_xdg_autostart {
            if self.systemd_skip {
                return false;
            }
            let Some(exec_bin) = self.exec_args.first() else {
                return false;
            };
            if !try_exec_is_executable(exec_bin, path_env) {
                return false;
            }
        }
        let desktop_matches = if systemd_xdg_autostart && self.gnome_autostart_phase.is_some() {
            let filtered_only = self.only_show_in.as_ref().map(|allowed| {
                allowed
                    .iter()
                    .filter(|name| name.as_str() != "GNOME")
                    .cloned()
                    .collect::<Vec<String>>()
            });
            let mut effective_not = self.not_show_in.clone();
            if !effective_not.iter().any(|name| name == "GNOME") {
                effective_not.push("GNOME".to_owned());
            }
            desktop_env_matches(filtered_only.as_deref(), &effective_not, current_desktops)
        } else {
            desktop_env_matches(self.only_show_in.as_deref(), &self.not_show_in, current_desktops)
        };
        if !desktop_matches {
            return false;
        }
        if let Some(try_exec) = self.try_exec.as_deref()
            && !try_exec_is_executable(try_exec, path_env)
        {
            return false;
        }
        true
    }

    /// Evaluates whether this desktop entry would autostart in the current process environment
    /// (`XDG_CURRENT_DESKTOP`, `PATH`, and active systemd XDG autostart management).
    pub fn is_enabled_in_current_env(&self) -> bool {
        let current_desktop_raw = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let current_desktops: Vec<&str> = current_desktop_raw
            .split(':')
            .filter(|name| !name.is_empty())
            .collect();
        let path_env = std::env::var_os("PATH");
        self.is_enabled_for_session(&current_desktops, path_env.as_deref(), is_systemd_xdg_autostart_active())
    }
}

/// Locates `systemd-xdg-autostart-generator` in standard Linux systemd user-generator directories.
pub fn find_systemd_xdg_autostart_generator() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        const CANDIDATES: &[&str] = &[
            "/etc/systemd/user-generators/systemd-xdg-autostart-generator",
            "/run/systemd/user-generators/systemd-xdg-autostart-generator",
            "/usr/local/lib/systemd/user-generators/systemd-xdg-autostart-generator",
            "/usr/lib/systemd/user-generators/systemd-xdg-autostart-generator",
            "/lib/systemd/user-generators/systemd-xdg-autostart-generator",
            "/run/current-system/systemd/lib/systemd/user-generators/systemd-xdg-autostart-generator",
        ];
        CANDIDATES
            .iter()
            .map(Path::new)
            .find(|path| is_executable_file(path))
            .map(Path::to_path_buf)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Parses the `ActiveState` value reported for `xdg-desktop-autostart.target` by `systemctl --user`.
pub fn parse_systemd_autostart_target_state(active_state: &str) -> bool {
    matches!(active_state.trim(), "active" | "activating" | "reloading")
}

/// Returns whether the given systemd runtime state indicates that the current graphical session
/// actively schedules XDG autostart entries via `xdg-desktop-autostart.target`.
pub fn is_systemd_xdg_autostart_active_for(
    systemd_booted_dir: &Path,
    xdg_runtime_dir: Option<&Path>,
    generator_exists: bool,
    target_active_state: Option<&str>,
) -> bool {
    if !systemd_booted_dir.is_dir() || !generator_exists {
        return false;
    }
    let user_manager_present = xdg_runtime_dir.is_some_and(has_user_systemd_runtime);
    if !user_manager_present {
        return false;
    }
    target_active_state.is_some_and(parse_systemd_autostart_target_state)
}

fn has_user_systemd_runtime(runtime_dir: &Path) -> bool {
    let user_systemd = runtime_dir.join("systemd");
    user_systemd.join("private").exists()
        || user_systemd.join("io.systemd.Manager").exists()
        || runtime_dir.join("bus").exists()
}

/// Queries `xdg-desktop-autostart.target`'s `ActiveState` via the given `systemctl` executable,
/// reading stdout non-blockingly under `timeout` so lingering background processes holding stdout
/// cannot block the caller.
#[cfg(target_os = "linux")]
pub fn query_systemd_target_state_via(systemctl: &OsStr, timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    const MAX_STDOUT_BYTES: usize = 64;

    fn drain_nonblocking(stdout: &mut std::process::ChildStdout, out: &mut Vec<u8>) -> bool {
        let mut buf = [0u8; MAX_STDOUT_BYTES];
        loop {
            let remaining = MAX_STDOUT_BYTES.saturating_sub(out.len());
            if remaining == 0 {
                return true;
            }
            match stdout.read(&mut buf[..remaining]) {
                Ok(0) => return true,
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                    if out.contains(&b'\n') || out.len() >= MAX_STDOUT_BYTES {
                        return true;
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return false,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return true,
            }
        }
    }

    let mut child = Command::new(systemctl)
        .args([
            "--user",
            "--no-pager",
            "show",
            "-p",
            "ActiveState",
            "--value",
            "xdg-desktop-autostart.target",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    if let Ok(flags) = fcntl_getfl(&stdout) {
        let _ = fcntl_setfl(&stdout, flags | OFlags::NONBLOCK);
    }

    let start = Instant::now();
    let mut out = Vec::with_capacity(MAX_STDOUT_BYTES);
    let mut done_reading = false;
    let mut exit_status = None;

    loop {
        if !done_reading {
            done_reading = drain_nonblocking(&mut stdout, &mut out);
        }
        if exit_status.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => exit_status = Some(status),
                Ok(None) => {},
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                },
            }
        }
        if let Some(status) = exit_status {
            if !status.success() {
                return None;
            }
            if !done_reading {
                done_reading = drain_nonblocking(&mut stdout, &mut out);
            }
            if done_reading || start.elapsed() >= timeout {
                break;
            }
        } else if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    drop(stdout);
    let status = exit_status?;
    if !status.success() {
        return None;
    }
    let line = out.split(|&b| b == b'\n').next().unwrap_or(&out);
    std::str::from_utf8(line).ok().map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn query_systemd_xdg_autostart_target_state() -> Option<String> {
    use std::time::Duration;

    const SYSTEMCTL_CANDIDATES: &[&str] = &[
        "/usr/bin/systemctl",
        "/bin/systemctl",
        "/run/current-system/sw/bin/systemctl",
    ];
    let systemctl = SYSTEMCTL_CANDIDATES
        .iter()
        .map(Path::new)
        .find(|path| is_executable_file(path))
        .map(|path| path.as_os_str())
        .unwrap_or_else(|| OsStr::new("systemctl"));

    query_systemd_target_state_via(systemctl, Duration::from_millis(500))
}

/// Returns whether the current Linux session is managed by systemd's XDG autostart target
/// (`xdg-desktop-autostart.target`).
pub fn is_systemd_xdg_autostart_active() -> bool {
    #[cfg(target_os = "linux")]
    {
        let booted_dir = Path::new("/run/systemd/system");
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        let generator_exists = find_systemd_xdg_autostart_generator().is_some();
        if !booted_dir.is_dir()
            || !generator_exists
            || !runtime_dir.as_deref().is_some_and(has_user_systemd_runtime)
        {
            return false;
        }
        let active_state = query_systemd_xdg_autostart_target_state();
        is_systemd_xdg_autostart_active_for(
            booted_dir,
            runtime_dir.as_deref(),
            generator_exists,
            active_state.as_deref(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Returns whether the given Flatpak sandbox marker file exists (normally `/.flatpak-info`).
pub fn is_flatpak_sandbox_at(marker_path: &Path) -> bool {
    marker_path.exists()
}

/// Returns whether the current process is running inside a Flatpak sandbox (`/.flatpak-info`).
pub fn is_flatpak_sandbox() -> bool {
    is_flatpak_sandbox_at(Path::new("/.flatpak-info"))
}

/// Returns whether `exe` is running inside a confined (non-classic) Snap package rooted at `snap_root` (`$SNAP`).
///
/// When `exe` resides under `snap_root`, reads `<snap_root>/meta/snap.yaml` (bounded by the entry file limit)
/// and skips sandbox rejection only when top-level `confinement` is explicitly `classic`.
pub fn is_snap_sandbox_for(snap_root: Option<&OsStr>, exe: &Path) -> bool {
    let Some(snap) = snap_root.filter(|val| !val.is_empty()) else {
        return false;
    };
    let snap_path = Path::new(snap);
    let inside_snap = exe.starts_with(snap_path)
        || fs::canonicalize(snap_path)
            .ok()
            .is_some_and(|canon| exe.starts_with(canon));
    if !inside_snap {
        return false;
    }
    let snap_yaml = snap_path.join("meta").join("snap.yaml");
    let Ok(bytes) = read_regular_file_bytes(&snap_yaml) else {
        return true;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return true;
    };
    !matches!(parse_snap_yaml_confinement(text).as_deref(), Some("classic"))
}

fn parse_snap_yaml_confinement(yaml: &str) -> Option<String> {
    let mut top_indent: Option<usize> = None;
    let mut found: Option<String> = None;
    for raw_line in yaml.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed_start = line.trim_start_matches(' ');
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') || trimmed_start.starts_with('\t') {
            continue;
        }
        if line == "..." {
            break;
        }
        if line == "---" || line.starts_with('%') {
            continue;
        }
        let indent = line.len() - trimmed_start.len();
        let target_indent = match top_indent {
            Some(level) => level,
            None => {
                if split_yaml_top_level_mapping(trimmed_start).is_some() {
                    top_indent = Some(indent);
                    indent
                } else {
                    continue;
                }
            },
        };
        if indent > target_indent {
            continue;
        }
        if indent < target_indent {
            return None;
        }
        let Some((key, rest)) = split_yaml_top_level_mapping(trimmed_start) else {
            continue;
        };
        if key != "confinement" {
            continue;
        }
        let value = parse_yaml_scalar_value(rest)?;
        if found.is_some() {
            return None;
        }
        found = Some(value);
    }
    found
}

fn split_yaml_top_level_mapping(line: &str) -> Option<(String, &str)> {
    if let Some(after_open) = line.strip_prefix('\'') {
        let (key, tail) = parse_yaml_single_quoted(after_open)?;
        let rest = tail.trim_start_matches([' ', '\t']).strip_prefix(':')?;
        return Some((key, rest));
    }
    if let Some(after_open) = line.strip_prefix('"') {
        let (key, tail) = parse_yaml_double_quoted(after_open)?;
        let rest = tail.trim_start_matches([' ', '\t']).strip_prefix(':')?;
        return Some((key, rest));
    }
    let (raw_key, rest) = line.split_once(':')?;
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let key = raw_key.trim_end_matches([' ', '\t']);
    if key.is_empty() {
        return None;
    }
    Some((key.to_owned(), rest))
}

fn parse_yaml_scalar_value(raw: &str) -> Option<String> {
    let val = raw.trim_start_matches([' ', '\t']);
    if val.is_empty() || val.starts_with('#') {
        return None;
    }
    if let Some(after_open) = val.strip_prefix('\'') {
        let (scalar, tail) = parse_yaml_single_quoted(after_open)?;
        let tail = tail.trim_start_matches([' ', '\t']);
        if !tail.is_empty() && !tail.starts_with('#') {
            return None;
        }
        return (!scalar.is_empty()).then_some(scalar);
    }
    if let Some(after_open) = val.strip_prefix('"') {
        let (scalar, tail) = parse_yaml_double_quoted(after_open)?;
        let tail = tail.trim_start_matches([' ', '\t']);
        if !tail.is_empty() && !tail.starts_with('#') {
            return None;
        }
        return (!scalar.is_empty()).then_some(scalar);
    }
    // Plain scalar: `#` starts a comment only when preceded by space/tab.
    let mut end = val.len();
    let bytes = val.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'#' && i > 0 && matches!(bytes[i - 1], b' ' | b'\t') {
            end = i;
            break;
        }
    }
    let plain = val[..end].trim_end_matches([' ', '\t']);
    (!plain.is_empty()).then(|| plain.to_owned())
}

fn parse_yaml_single_quoted(input: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if let Some(&(_, '\'')) = chars.peek() {
                chars.next();
                out.push('\'');
                continue;
            }
            return Some((out, &input[idx + 1..]));
        }
        out.push(ch);
    }
    None
}

fn parse_yaml_double_quoted(input: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = input.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '"' {
            return Some((out, &input[idx + 1..]));
        }
        if ch == '\\' {
            let (_, esc) = chars.next()?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '0' => out.push('\0'),
                ' ' => out.push(' '),
                _ => return None,
            }
        } else {
            out.push(ch);
        }
    }
    None
}

/// Returns whether the current process is running inside a Snap sandbox.
pub fn is_snap_sandbox() -> bool {
    let snap_root = std::env::var_os("SNAP");
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    is_snap_sandbox_for(snap_root.as_deref(), &exe)
}

/// Returns whether the current Linux process is running inside a Flatpak or Snap sandbox.
pub fn is_linux_sandboxed() -> bool {
    is_flatpak_sandbox() || is_snap_sandbox()
}

const MINIMAL_HIDDEN_DESKTOP_ENTRY: &[u8] = b"[Desktop Entry]\nHidden=true\n";

/// Filesystem store managing XDG `.desktop` autostart entries under `<config_home>/autostart`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartStore {
    xdg_config_home: PathBuf,
    xdg_config_dirs: Vec<PathBuf>,
}

impl AutostartStore {
    /// Creates an isolated XDG autostart store rooted at an explicit `XDG_CONFIG_HOME` directory
    /// with no system `XDG_CONFIG_DIRS`.
    pub fn with_xdg_config_home(path: impl Into<PathBuf>) -> Self {
        Self {
            xdg_config_home: path.into(),
            xdg_config_dirs: Vec::new(),
        }
    }

    /// Creates an XDG autostart store with explicit `XDG_CONFIG_HOME` and `XDG_CONFIG_DIRS`.
    pub fn with_xdg_dirs(xdg_config_home: impl Into<PathBuf>, xdg_config_dirs: Vec<PathBuf>) -> Self {
        Self {
            xdg_config_home: xdg_config_home.into(),
            xdg_config_dirs,
        }
    }

    /// Resolves the XDG autostart store from `XDG_CONFIG_HOME` (or `$HOME/.config`) and
    /// `XDG_CONFIG_DIRS` (defaulting to `/etc/xdg`).
    pub fn from_env() -> Result<Self, AutostartError> {
        if cfg!(target_os = "linux") && is_linux_sandboxed() {
            return Err(AutostartError::Unavailable(
                "XDG autostart files in a Flatpak or Snap sandbox are not launched by the host desktop"
                    .to_owned(),
            ));
        }
        let xdg_config_dirs = xdg_config_dirs_from_env();
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            let xdg_path = PathBuf::from(xdg);
            if xdg_path.is_absolute() {
                return Ok(Self::with_xdg_dirs(xdg_path, xdg_config_dirs));
            }
        }
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| {
                AutostartError::Unavailable(
                    "neither absolute XDG_CONFIG_HOME nor absolute HOME is set in environment".to_owned(),
                )
            })?;
        Ok(Self::with_xdg_dirs(home.join(".config"), xdg_config_dirs))
    }

    /// Returns the `<xdg_config_home>/autostart` directory path.
    pub fn autostart_dir(&self) -> PathBuf {
        self.xdg_config_home.join("autostart")
    }

    /// Returns `<xdg_config_home>/autostart/<id>.desktop` after validating `id`.
    pub fn entry_path(&self, id: &str) -> Result<PathBuf, AutostartError> {
        let file_name = desktop_file_name(id)?;
        Ok(self.autostart_dir().join(file_name))
    }

    /// Writes `<id>.desktop` atomically and returns the created file path.
    pub fn enable(
        &self,
        id: &str,
        name: &str,
        executable: &str,
        args: &[String],
        hidden: bool,
        comment: Option<&str>,
    ) -> Result<PathBuf, AutostartError> {
        let path = self.entry_path(id)?;
        let content = format_desktop_entry(name, executable, args, hidden, comment)?;
        atomic_write(&path, content.as_bytes())?;
        Ok(path)
    }

    /// Disables `<id>.desktop`.
    ///
    /// When a lower-priority `<id>.desktop` exists in `XDG_CONFIG_DIRS`, atomically writes a
    /// minimal user-level `Hidden=true` override instead of removing the user file so the
    /// system entry is not re-enabled. Otherwise removes the user file (idempotent).
    pub fn disable(&self, id: &str) -> Result<(), AutostartError> {
        let file_name = desktop_file_name(id)?;
        let path = self.autostart_dir().join(&file_name);
        if self.has_system_entry(&file_name)? {
            atomic_write(&path, MINIMAL_HIDDEN_DESKTOP_ENTRY)?;
            return Ok(());
        }
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err)
                if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) =>
            {
                Ok(())
            },
            Err(err) => Err(AutostartError::from(err)),
        }
    }

    /// Reads and parses the highest-precedence `<id>.desktop` across `XDG_CONFIG_HOME` and
    /// `XDG_CONFIG_DIRS` if it exists on disk.
    pub fn read_entry(&self, id: &str) -> Result<Option<(PathBuf, ParsedDesktopEntry)>, AutostartError> {
        let file_name = desktop_file_name(id)?;
        let user_path = self.autostart_dir().join(&file_name);
        match read_regular_file_bytes(&user_path) {
            Ok(bytes) => {
                let content = decode_entry_utf8(&user_path, bytes)?;
                let parsed = parse_desktop_entry(&content)?;
                return Ok(Some((user_path, parsed)));
            },
            Err(err)
                if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            },
            Err(err) => return Err(AutostartError::from(err)),
        }

        for dir in &self.xdg_config_dirs {
            if dir == &self.xdg_config_home {
                continue;
            }
            let sys_path = dir.join("autostart").join(&file_name);
            match read_regular_file_bytes(&sys_path) {
                Ok(bytes) => {
                    let content = decode_entry_utf8(&sys_path, bytes)?;
                    let parsed = parse_desktop_entry(&content)?;
                    return Ok(Some((sys_path, parsed)));
                },
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {},
                Err(err) => return Err(AutostartError::from(err)),
            }
        }

        Ok(None)
    }

    /// Returns the configured `XDG_CONFIG_HOME` root.
    pub fn xdg_config_home(&self) -> &Path {
        &self.xdg_config_home
    }

    /// Returns the configured system `XDG_CONFIG_DIRS` roots in priority order.
    pub fn xdg_config_dirs(&self) -> &[PathBuf] {
        &self.xdg_config_dirs
    }

    fn has_system_entry(&self, file_name: &str) -> Result<bool, AutostartError> {
        for dir in &self.xdg_config_dirs {
            if dir == &self.xdg_config_home {
                continue;
            }
            let sys_path = dir.join("autostart").join(file_name);
            match fs::metadata(&sys_path) {
                Ok(_) => return Ok(true),
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {},
                Err(err) => return Err(AutostartError::from(err)),
            }
        }
        Ok(false)
    }
}

fn desktop_file_name(id: &str) -> Result<String, AutostartError> {
    let valid_id = validate_id(id)?;
    let file_name = format!("{valid_id}.desktop");
    validate_entry_filename(&file_name)?;
    Ok(file_name)
}

fn xdg_config_dirs_from_env() -> Vec<PathBuf> {
    if let Some(raw) = std::env::var_os("XDG_CONFIG_DIRS")
        && !raw.is_empty()
    {
        return std::env::split_paths(&raw)
            .filter(|path| path.is_absolute())
            .collect();
    }
    vec![PathBuf::from("/etc/xdg")]
}

/// Formats a FreeDesktop Desktop Entry `[Desktop Entry]` autostart file.
pub fn format_desktop_entry(
    name: &str,
    executable: &str,
    args: &[String],
    hidden: bool,
    comment: Option<&str>,
) -> Result<String, AutostartError> {
    let valid_name = validate_name(name)?;
    let valid_comment = validate_comment(comment)?;
    if executable.trim().is_empty()
        || executable.contains('=')
        || (executable.contains('/') && !executable.starts_with('/'))
        || contains_unsupported_desktop_control(executable)
    {
        return Err(AutostartError::InvalidInput("autostart executable path is invalid".to_owned()));
    }
    validate_args(args)?;
    for arg in args {
        if contains_unsupported_desktop_control(arg) {
            return Err(AutostartError::InvalidInput(
                "autostart arguments contain control characters unsupported by desktop entries".to_owned(),
            ));
        }
    }

    let mut exec_tokens = Vec::with_capacity(1 + args.len());
    exec_tokens.push(quote_exec_arg(executable));
    for arg in args {
        exec_tokens.push(quote_exec_arg(arg));
    }
    let exec_raw = exec_tokens.join(" ");
    let exec_escaped = escape_desktop_string(&exec_raw);

    let mut out = String::new();
    out.push_str("[Desktop Entry]\n");
    out.push_str("Type=Application\n");
    out.push_str("Version=1.0\n");
    out.push_str("Name=");
    out.push_str(&escape_desktop_string(valid_name));
    out.push('\n');
    out.push_str("Exec=");
    out.push_str(&exec_escaped);
    out.push('\n');
    // Per FreeDesktop Desktop Entry Spec, `Hidden=true` marks an entry as deleted/disabled.
    // Keep `Hidden=false` so autostart stays active, and record launch-hidden intent separately.
    out.push_str("Hidden=false\n");
    out.push_str("X-GNOME-Autostart-enabled=true\n");
    if hidden {
        out.push_str("X-NSH-Hidden=true\n");
    }
    if let Some(comment_text) = valid_comment {
        out.push_str("Comment=");
        out.push_str(&escape_desktop_string(comment_text));
        out.push('\n');
    }
    Ok(out)
}

/// Parses a FreeDesktop `.desktop` file into [`ParsedDesktopEntry`].
pub fn parse_desktop_entry(content: &str) -> Result<ParsedDesktopEntry, AutostartError> {
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut entry_type: Option<String> = None;
    let mut name: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut desktop_hidden = false;
    let mut x_nsh_hidden = false;
    let mut gnome_enabled = true;
    let mut comment: Option<String> = None;
    let mut try_exec: Option<String> = None;
    let mut only_show_in: Option<Vec<String>> = None;
    let mut not_show_in: Vec<String> = Vec::new();
    let mut dbus_activatable = false;
    let mut systemd_skip = false;
    let mut gnome_autostart_phase: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                saw_desktop_entry = true;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((key, raw_val)) = line.split_once('=') else {
            return Err(AutostartError::Parse(format!("malformed desktop entry line: `{line}`")));
        };
        let key = key.trim();
        let val = raw_val.trim_start_matches([' ', '\t']);
        match key {
            "Type" => entry_type = Some(unescape_desktop_string(val)?),
            "Name" => name = Some(unescape_desktop_string(val)?),
            "Exec" => exec_raw = Some(unescape_desktop_string(val)?),
            "Hidden" => desktop_hidden = parse_desktop_bool(val)?,
            "X-NSH-Hidden" => x_nsh_hidden = parse_desktop_bool(val)?,
            "X-GNOME-Autostart-enabled" => gnome_enabled = parse_desktop_bool(val)?,
            "Comment" => comment = Some(unescape_desktop_string(val)?),
            "TryExec" => try_exec = Some(unescape_desktop_string(val)?),
            "OnlyShowIn" => only_show_in = Some(parse_desktop_string_list(val)?),
            "NotShowIn" => not_show_in = parse_desktop_string_list(val)?,
            "DBusActivatable" => dbus_activatable = parse_desktop_bool(val)?,
            "X-systemd-skip" => systemd_skip = parse_systemd_bool(val)?,
            "X-GNOME-Autostart-Phase" => gnome_autostart_phase = Some(unescape_desktop_string(val)?),
            _ => {},
        }
    }

    if !saw_desktop_entry {
        return Err(AutostartError::Parse("missing [Desktop Entry] group header".to_owned()));
    }

    if desktop_hidden {
        let exec_args = exec_raw
            .as_deref()
            .and_then(|line| parse_exec_args(line).ok())
            .unwrap_or_default();
        return Ok(ParsedDesktopEntry {
            name: name.unwrap_or_default(),
            exec_args,
            hidden: x_nsh_hidden,
            enabled: false,
            comment,
            try_exec,
            only_show_in,
            not_show_in,
            dbus_activatable,
            systemd_skip,
            gnome_autostart_phase,
        });
    }

    match entry_type.as_deref() {
        Some("Application") => {},
        Some(kind) => {
            return Err(AutostartError::Parse(format!(
                "unsupported desktop entry Type `{kind}` (expected `Application`)"
            )));
        },
        None => {
            return Err(AutostartError::Parse(
                "missing desktop entry Type key (expected `Application`)".to_owned(),
            ));
        },
    }

    let name = name.ok_or_else(|| AutostartError::Parse("missing Name key".to_owned()))?;
    let exec_args = match exec_raw {
        Some(exec_line) => parse_exec_args(&exec_line)?,
        None if dbus_activatable => Vec::new(),
        None => return Err(AutostartError::Parse("missing Exec key".to_owned())),
    };

    Ok(ParsedDesktopEntry {
        name,
        exec_args,
        hidden: x_nsh_hidden,
        enabled: gnome_enabled,
        comment,
        try_exec,
        only_show_in,
        not_show_in,
        dbus_activatable,
        systemd_skip,
        gnome_autostart_phase,
    })
}

fn desktop_env_matches(
    only_show_in: Option<&[String]>,
    not_show_in: &[String],
    current_desktops: &[&str],
) -> bool {
    if only_show_in.is_none() && not_show_in.is_empty() {
        return true;
    }
    for desktop in current_desktops {
        if let Some(allowed_list) = only_show_in
            && allowed_list.iter().any(|allowed| allowed == desktop)
        {
            return true;
        }
        if not_show_in.iter().any(|excluded| excluded == desktop) {
            return false;
        }
    }
    only_show_in.is_none()
}

fn try_exec_is_executable(try_exec: &str, path_env: Option<&OsStr>) -> bool {
    if try_exec.is_empty() {
        return false;
    }
    let candidate = Path::new(try_exec);
    if candidate.is_absolute() {
        return is_executable_file(candidate);
    }
    let Some(paths) = path_env else {
        return false;
    };
    for dir in std::env::split_paths(paths) {
        let search_dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir.as_path()
        };
        if is_executable_file(&search_dir.join(candidate)) {
            return true;
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        if !meta.is_file() {
            return false;
        }
        use rustix::fs::{Access, AtFlags, CWD, accessat};
        #[cfg(not(target_os = "android"))]
        let flags = AtFlags::EACCESS;
        #[cfg(target_os = "android")]
        let flags = AtFlags::empty();
        accessat(CWD, path, Access::EXEC_OK, flags).is_ok()
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn parse_desktop_string_list(input: &str) -> Result<Vec<String>, AutostartError> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('s') => current.push(' '),
                Some('n') => current.push('\n'),
                Some('t') => current.push('\t'),
                Some('r') => current.push('\r'),
                Some('\\') => current.push('\\'),
                Some(';') => current.push(';'),
                Some(other) => {
                    current.push('\\');
                    current.push(other);
                },
                None => {
                    return Err(AutostartError::Parse(
                        "trailing backslash in desktop entry string list".to_owned(),
                    ));
                },
            }
        } else if ch == ';' {
            if !current.is_empty() {
                items.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        items.push(current);
    }
    Ok(items)
}

fn parse_desktop_bool(val: &str) -> Result<bool, AutostartError> {
    match val.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(AutostartError::Parse(format!("invalid desktop boolean `{other}`"))),
    }
}

fn parse_systemd_bool(val: &str) -> Result<bool, AutostartError> {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "y" | "true" | "t" | "on" => Ok(true),
        "0" | "no" | "n" | "false" | "f" | "off" => Ok(false),
        _ => Err(AutostartError::Parse(format!("invalid systemd boolean `{}`", val.trim()))),
    }
}

fn escape_desktop_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, ch) in input.chars().enumerate() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ' ' if idx == 0 => out.push_str("\\s"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_desktop_string(input: &str) -> Result<String, AutostartError> {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                },
                None => {
                    return Err(AutostartError::Parse(
                        "trailing backslash in desktop entry value".to_owned(),
                    ));
                },
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn contains_unsupported_desktop_control(value: &str) -> bool {
    value.chars().any(|ch| ch.is_ascii_control() && ch != '\t')
}

fn quote_exec_arg(arg: &str) -> String {
    const RESERVED: &[char] = &[
        ' ', '\t', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`',
    ];
    let escaped_pct = arg.replace('%', "%%");
    if !escaped_pct.is_empty() && !escaped_pct.contains(RESERVED) {
        return escaped_pct;
    }
    let mut quoted = String::with_capacity(escaped_pct.len() + 2);
    quoted.push('"');
    for ch in escaped_pct.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    quoted
}

fn decode_exec_percent(input: &str) -> Result<String, AutostartError> {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.next() {
                Some('%') => out.push('%'),
                Some(
                    code @ ('f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'i' | 'c' | 'k' | 'v' | 'm'),
                ) => {
                    out.push('%');
                    out.push(code);
                },
                Some(other) => {
                    return Err(AutostartError::Parse(format!("unknown Exec field code `%{other}`")));
                },
                None => {
                    return Err(AutostartError::Parse("trailing `%` in Exec argument".to_owned()));
                },
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_exec_args(exec_line: &str) -> Result<Vec<String>, AutostartError> {
    if exec_line.contains('\0') {
        return Err(AutostartError::Parse("Exec line must not contain NUL bytes".to_owned()));
    }

    let mut args = Vec::new();
    let mut chars = exec_line.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if matches!(ch, ' ' | '\t') {
            chars.next();
            continue;
        }
        let mut current = String::new();
        if ch == '"' {
            chars.next();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '"' {
                    closed = true;
                    break;
                }
                if c == '\\' {
                    let escaped = chars.next().ok_or_else(|| {
                        AutostartError::Parse("unterminated escape in Exec line".to_owned())
                    })?;
                    current.push(escaped);
                } else {
                    current.push(c);
                }
            }
            if !closed {
                return Err(AutostartError::Parse("unterminated quoted argument in Exec line".to_owned()));
            }
            if let Some(&next) = chars.peek()
                && !matches!(next, ' ' | '\t')
            {
                return Err(AutostartError::Parse(
                    "quoted argument in Exec line must be followed by whitespace or end of line".to_owned(),
                ));
            }
            args.push(decode_exec_percent(&current)?);
        } else {
            while let Some(&c) = chars.peek() {
                if matches!(c, ' ' | '\t') {
                    break;
                }
                if matches!(c, '"' | '\'') {
                    return Err(AutostartError::Parse(
                        "unexpected unescaped quote inside unquoted Exec argument".to_owned(),
                    ));
                }
                chars.next();
                if c == '\\' {
                    let escaped = chars.next().ok_or_else(|| {
                        AutostartError::Parse("trailing escape in Exec argument".to_owned())
                    })?;
                    current.push(escaped);
                } else {
                    current.push(c);
                }
            }
            args.push(decode_exec_percent(&current)?);
        }
    }

    let Some(executable) = args.first() else {
        return Err(AutostartError::Parse("Exec key must contain a non-empty executable".to_owned()));
    };
    if executable.is_empty() {
        return Err(AutostartError::Parse("Exec key must contain a non-empty executable".to_owned()));
    }
    if executable.contains('=') {
        return Err(AutostartError::Parse("Exec executable must not contain `=`".to_owned()));
    }
    if executable.contains('/') && !executable.starts_with('/') {
        return Err(AutostartError::Parse(
            "Exec executable must be an absolute path or bare program name".to_owned(),
        ));
    }

    Ok(args)
}
