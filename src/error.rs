//! Error types for `libautostart` with stable machine-readable error codes.

use std::fmt;

/// Stable error code for capability or access denials.
pub const ERR_ACCESS_DENIED: &str = "ERR_ACCESS_DENIED";
/// Stable error code when autostart management is unavailable on the current platform or environment.
pub const ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: &str = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";

/// Error returned by autostart operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartError {
    /// Caller does not hold the required permission or capability.
    AccessDenied {
        /// Human-readable reason.
        message: String,
        /// Target autostart identifier.
        id: String,
    },
    /// Caller supplied an invalid identifier, executable path, or argument.
    InvalidInput(String),
    /// Autostart management is unavailable on the current platform or environment.
    Unavailable(String),
    /// Failed to parse an existing desktop/plist/registry entry.
    Parse(String),
    /// Underlying filesystem or registry I/O error.
    Io {
        /// Human-readable message.
        message: String,
        /// POSIX/OS error code.
        code: &'static str,
    },
}

impl AutostartError {
    /// Returns the stable error code associated with this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AccessDenied { .. } => ERR_ACCESS_DENIED,
            Self::InvalidInput(_) | Self::Parse(_) => "EINVAL",
            Self::Unavailable(_) => ERR_FEATURE_UNAVAILABLE_ON_PLATFORM,
            Self::Io { code, .. } => code,
        }
    }
}

impl fmt::Display for AutostartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AccessDenied { message, .. }
            | Self::InvalidInput(message)
            | Self::Unavailable(message)
            | Self::Parse(message)
            | Self::Io { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for AutostartError {}

impl From<std::io::Error> for AutostartError {
    fn from(error: std::io::Error) -> Self {
        let code = io_code(&error).unwrap_or("EIO");
        Self::Io {
            message: error.to_string(),
            code,
        }
    }
}

/// Maps a [`std::io::Error`] to its POSIX/Node-style error code (`ENOENT`, `EACCES`, `EEXIST`, ...).
pub fn io_code(error: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind as K;

    #[cfg(unix)]
    if let Some(code) = error.raw_os_error().and_then(errno_name) {
        return Some(code);
    }
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error().and_then(win32_error_name) {
        return Some(code);
    }

    Some(match error.kind() {
        K::NotFound => "ENOENT",
        K::PermissionDenied => "EACCES",
        K::AlreadyExists => "EEXIST",
        K::NotADirectory => "ENOTDIR",
        K::IsADirectory => "EISDIR",
        K::DirectoryNotEmpty => "ENOTEMPTY",
        K::InvalidFilename => "ENAMETOOLONG",
        K::ReadOnlyFilesystem => "EROFS",
        K::CrossesDevices => "EXDEV",
        K::StorageFull => "ENOSPC",
        K::QuotaExceeded => "EDQUOT",
        K::FileTooLarge => "EFBIG",
        K::ResourceBusy => "EBUSY",
        K::ExecutableFileBusy => "ETXTBSY",
        K::Deadlock => "EDEADLK",
        K::TooManyLinks => "EMLINK",
        K::ArgumentListTooLong => "E2BIG",
        K::Interrupted => "EINTR",
        K::WouldBlock => "EAGAIN",
        K::TimedOut => "ETIMEDOUT",
        K::BrokenPipe => "EPIPE",
        K::ConnectionRefused => "ECONNREFUSED",
        K::ConnectionReset => "ECONNRESET",
        K::ConnectionAborted => "ECONNABORTED",
        K::NotConnected => "ENOTCONN",
        K::AddrInUse => "EADDRINUSE",
        K::AddrNotAvailable => "EADDRNOTAVAIL",
        K::HostUnreachable => "EHOSTUNREACH",
        K::NetworkUnreachable => "ENETUNREACH",
        K::NetworkDown => "ENETDOWN",
        K::InvalidInput => "EINVAL",
        K::Unsupported => "ENOTSUP",
        K::OutOfMemory => "ENOMEM",
        _ => return None,
    })
}

#[cfg(unix)]
fn errno_name(errno: i32) -> Option<&'static str> {
    let names: &[(i32, &str)] = &[
        (libc::ENOENT, "ENOENT"),
        (libc::EACCES, "EACCES"),
        (libc::EPERM, "EPERM"),
        (libc::EEXIST, "EEXIST"),
        (libc::ENOTDIR, "ENOTDIR"),
        (libc::EISDIR, "EISDIR"),
        (libc::ENOTEMPTY, "ENOTEMPTY"),
        (libc::ELOOP, "ELOOP"),
        (libc::ENAMETOOLONG, "ENAMETOOLONG"),
        (libc::EBADF, "EBADF"),
        (libc::EBUSY, "EBUSY"),
        (libc::EINVAL, "EINVAL"),
        (libc::EMFILE, "EMFILE"),
        (libc::ENFILE, "ENFILE"),
        (libc::ENOSPC, "ENOSPC"),
        (libc::EROFS, "EROFS"),
        (libc::EXDEV, "EXDEV"),
        (libc::EAGAIN, "EAGAIN"),
        (libc::ENXIO, "ENXIO"),
        (libc::ETXTBSY, "ETXTBSY"),
        (libc::EFBIG, "EFBIG"),
        (libc::EMLINK, "EMLINK"),
        (libc::EPIPE, "EPIPE"),
        (libc::ENOEXEC, "ENOEXEC"),
    ];
    names.iter().find(|(n, _)| *n == errno).map(|(_, name)| *name)
}

#[cfg(windows)]
fn win32_error_name(error: i32) -> Option<&'static str> {
    use windows_sys::Win32::Foundation as F;

    let code = u32::try_from(error).ok()?;
    Some(match code {
        F::ERROR_CANT_RESOLVE_FILENAME => "ELOOP",
        F::ERROR_TOO_MANY_OPEN_FILES | F::ERROR_NO_MORE_SEARCH_HANDLES => "EMFILE",
        F::ERROR_INVALID_HANDLE => "EBADF",
        F::ERROR_BAD_EXE_FORMAT
        | F::ERROR_INVALID_EXE_SIGNATURE
        | F::ERROR_EXE_MARKED_INVALID
        | F::ERROR_EXE_MACHINE_TYPE_MISMATCH => "ENOEXEC",
        F::ERROR_SHARING_VIOLATION
        | F::ERROR_LOCK_VIOLATION
        | F::ERROR_CURRENT_DIRECTORY
        | F::ERROR_DRIVE_LOCKED
        | F::ERROR_BUSY_DRIVE
        | F::ERROR_PIPE_BUSY
        | F::ERROR_OPEN_FILES
        | F::ERROR_ACTIVE_CONNECTIONS
        | F::ERROR_DEVICE_IN_USE => "EBUSY",
        F::ERROR_PRIVILEGE_NOT_HELD | F::ERROR_CANNOT_MAKE | F::ERROR_NOT_OWNER => "EPERM",
        F::ERROR_INVALID_ACCESS | F::ERROR_NETWORK_ACCESS_DENIED | F::ERROR_CANT_ACCESS_FILE => "EACCES",
        F::ERROR_NO_MORE_FILES
        | F::ERROR_MOD_NOT_FOUND
        | F::ERROR_PROC_NOT_FOUND
        | F::ERROR_ENVVAR_NOT_FOUND => "ENOENT",
        F::ERROR_PIPE_NOT_CONNECTED => "EPIPE",
        F::ERROR_NOT_SUPPORTED | F::ERROR_SYMLINK_NOT_SUPPORTED => "ENOTSUP",
        F::ERROR_FILE_INVALID => "ENXIO",
        _ => return None,
    })
}
