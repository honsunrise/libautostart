//! Input validation and atomic file persistence for autostart entries.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::AutostartError;

/// Maximum size in bytes allowed for reading or writing a `.desktop` or `.plist` autostart entry (1 MiB).
pub const MAX_ENTRY_FILE_BYTES: usize = 1024 * 1024;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Validates an autostart identifier (`[A-Za-z0-9._-]+`, rejecting path traversal and control chars).
pub fn validate_id(id: &str) -> Result<&str, AutostartError> {
    if id.is_empty() || id.len() > 255 {
        return Err(AutostartError::InvalidInput(
            "autostart id must be between 1 and 255 bytes".to_owned(),
        ));
    }
    if id == "." || id == ".." {
        return Err(AutostartError::InvalidInput(format!(
            "autostart id `{id}` must not contain path traversal"
        )));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(AutostartError::InvalidInput(format!(
            "autostart id `{id}` may only contain ASCII letters, digits, `.`, `_`, and `-`"
        )));
    }
    Ok(id)
}

/// Validates a human-readable application name.
pub fn validate_name(name: &str) -> Result<&str, AutostartError> {
    if name.trim().is_empty() {
        return Err(AutostartError::InvalidInput("autostart name must not be empty".to_owned()));
    }
    if name.contains(['\0', '\r', '\n']) {
        return Err(AutostartError::InvalidInput(
            "autostart name must not contain control characters".to_owned(),
        ));
    }
    Ok(name)
}

/// Validates an optional comment field.
pub fn validate_comment(comment: Option<&str>) -> Result<Option<&str>, AutostartError> {
    if let Some(text) = comment {
        if text.contains(['\0', '\r', '\n']) {
            return Err(AutostartError::InvalidInput(
                "autostart comment must not contain control characters".to_owned(),
            ));
        }
        return Ok(Some(text));
    }
    Ok(None)
}

/// Resolves the default executable path on Linux when running inside an AppImage mount.
///
/// When `exe` resides inside a non-empty absolute `appdir` (`APPDIR`), returns the absolute
/// `appimage` (`APPIMAGE`) path instead of the ephemeral mount path, or
/// [`AutostartError::Unavailable`] when no persistent absolute `APPIMAGE` path is available.
/// When `exe` is outside `appdir` (or `appdir` is unset, empty, or relative), returns `exe` unchanged.
pub fn resolve_appimage_executable(
    exe: &Path,
    appdir: Option<&OsStr>,
    appimage: Option<&OsStr>,
) -> Result<PathBuf, AutostartError> {
    let Some(appdir_raw) = appdir.filter(|val| !val.is_empty()) else {
        return Ok(exe.to_path_buf());
    };
    let appdir_path = Path::new(appdir_raw);
    if !appdir_path.is_absolute() {
        return Ok(exe.to_path_buf());
    }
    let inside_appdir = exe.starts_with(appdir_path)
        || fs::canonicalize(appdir_path)
            .ok()
            .is_some_and(|canon| exe.starts_with(canon));
    if !inside_appdir {
        return Ok(exe.to_path_buf());
    }
    let Some(appimage_raw) = appimage.filter(|val| !val.is_empty()) else {
        return Err(AutostartError::Unavailable(
            "AppImage process has no persistent APPIMAGE executable path".to_owned(),
        ));
    };
    let appimage_path = Path::new(appimage_raw);
    if !appimage_path.is_absolute() {
        return Err(AutostartError::Unavailable(
            "AppImage APPIMAGE path must be absolute".to_owned(),
        ));
    }
    Ok(appimage_path.to_path_buf())
}

/// Validates an explicit executable path or falls back to `std::env::current_exe()`.
pub fn resolve_executable(executable: Option<&str>) -> Result<String, AutostartError> {
    resolve_executable_with_default(executable, std::env::current_exe)
}

/// Validates an explicit executable path or resolves a default path via `default_program`.
pub fn resolve_executable_with_default<F>(
    executable: Option<&str>,
    default_program: F,
) -> Result<String, AutostartError>
where
    F: FnOnce() -> std::io::Result<PathBuf>,
{
    match executable {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(AutostartError::InvalidInput(
                    "autostart executable path must not be empty".to_owned(),
                ));
            }
            if raw.contains(['\0', '\r', '\n']) {
                return Err(AutostartError::InvalidInput(
                    "autostart executable path must not contain control characters".to_owned(),
                ));
            }
            Ok(raw.to_owned())
        },
        None => {
            let raw_exe = default_program().map_err(AutostartError::from)?;
            #[cfg(target_os = "linux")]
            let exe = resolve_appimage_executable(
                &raw_exe,
                std::env::var_os("APPDIR").as_deref(),
                std::env::var_os("APPIMAGE").as_deref(),
            )?;
            #[cfg(not(target_os = "linux"))]
            let exe = raw_exe;
            let meta = fs::metadata(&exe).map_err(AutostartError::from)?;
            if !meta.is_file() {
                return Err(AutostartError::InvalidInput(format!(
                    "current executable path `{}` is not a regular file",
                    exe.display()
                )));
            }
            #[cfg(unix)]
            {
                use rustix::fs::{Access, AtFlags, CWD, accessat};
                #[cfg(not(target_os = "android"))]
                let flags = AtFlags::EACCESS;
                #[cfg(target_os = "android")]
                let flags = AtFlags::empty();
                if let Err(err) = accessat(CWD, &exe, Access::EXEC_OK, flags) {
                    return Err(AutostartError::from(std::io::Error::from(err)));
                }
            }
            let text = exe.to_str().ok_or_else(|| {
                AutostartError::InvalidInput("current executable path is not valid UTF-8".to_owned())
            })?;
            if text.contains(['\0', '\r', '\n']) {
                return Err(AutostartError::InvalidInput(
                    "current executable path must not contain control characters".to_owned(),
                ));
            }
            Ok(text.to_owned())
        },
    }
}

/// Validates command-line arguments passed to the autostart entry.
pub fn validate_args(args: &[String]) -> Result<(), AutostartError> {
    for arg in args {
        if arg.contains(['\0', '\r', '\n']) {
            return Err(AutostartError::InvalidInput(
                "autostart arguments must not contain NUL or newline characters".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Validates that a generated entry filename fits within the standard 255-byte filesystem limit.
pub(crate) fn validate_entry_filename(file_name: &str) -> Result<(), AutostartError> {
    if file_name.len() > 255 {
        return Err(AutostartError::InvalidInput(format!(
            "autostart entry filename `{file_name}` exceeds 255 bytes"
        )));
    }
    Ok(())
}

/// Reads raw bytes of a regular file without blocking on FIFOs or special files on Unix,
/// bounded by [`MAX_ENTRY_FILE_BYTES`] (returning `EFBIG` / `ErrorKind::FileTooLarge` when exceeded).
pub(crate) fn read_regular_file_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    read_regular_file_bytes_limited(path, MAX_ENTRY_FILE_BYTES)
}

/// Reads raw bytes of a regular file up to `max_bytes`, failing with `ErrorKind::FileTooLarge` (`EFBIG`)
/// if the file exceeds `max_bytes`.
pub(crate) fn read_regular_file_bytes_limited(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let mut open_opts = OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = open_opts.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("autostart entry `{}` is not a regular file", path.display()),
        ));
    }
    if metadata.len() > max_bytes as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!("autostart entry `{}` exceeds maximum size of {max_bytes} bytes", path.display()),
        ));
    }
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!("autostart entry `{}` exceeds maximum size of {max_bytes} bytes", path.display()),
        ));
    }
    Ok(bytes)
}

/// Decodes raw autostart entry bytes as UTF-8, mapping encoding errors to [`AutostartError::Parse`].
pub(crate) fn decode_entry_utf8(path: &Path, bytes: Vec<u8>) -> Result<String, AutostartError> {
    String::from_utf8(bytes).map_err(|err| {
        AutostartError::Parse(format!("autostart entry `{}` is not valid UTF-8: {err}", path.display()))
    })
}

/// Writes `content` to `path` atomically by staging a temporary sibling file and renaming.
pub fn atomic_write(path: &Path, content: &[u8]) -> Result<(), AutostartError> {
    if content.len() > MAX_ENTRY_FILE_BYTES {
        return Err(AutostartError::from(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!(
                "autostart entry `{}` exceeds maximum size of {MAX_ENTRY_FILE_BYTES} bytes",
                path.display()
            ),
        )));
    }
    let parent = path.parent().ok_or_else(|| {
        AutostartError::InvalidInput(format!(
            "autostart entry path `{}` has no parent directory",
            path.display()
        ))
    })?;
    #[cfg(unix)]
    create_dir_all_owner_accessible(parent)?;
    #[cfg(not(unix))]
    fs::create_dir_all(parent)?;

    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".nsh-autostart.tmp.{}.{seq}", std::process::id()));

    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    let mut file = open_opts.open(&tmp_path).map_err(AutostartError::from)?;

    let write_res = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(AutostartError::from(err));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AutostartError::from(err));
    }
    Ok(())
}

#[cfg(unix)]
fn create_dir_all_owner_accessible(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if dir.as_os_str().is_empty() || dir.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = dir;
    while !cur.exists() {
        missing.push(cur);
        match cur.parent() {
            Some(parent) if !parent.as_os_str().is_empty() && parent != cur => cur = parent,
            _ => break,
        }
    }
    for sub in missing.into_iter().rev() {
        match fs::create_dir(sub) {
            Ok(()) => {
                if let Err(err) = fs::set_permissions(sub, fs::Permissions::from_mode(0o700)) {
                    let _ = fs::remove_dir(sub);
                    return Err(err);
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if !sub.is_dir() {
                    return Err(err);
                }
            },
            Err(err) => return Err(err),
        }
    }
    Ok(())
}
