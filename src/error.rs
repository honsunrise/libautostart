//! Error types for `nsh-autostart` with stable NSH/Node error codes.

use std::fmt;

use nsh_core::element::{JsError, codes, io_code};

/// Error returned by autostart operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartError {
    /// App capabilities do not grant `capabilities.application`.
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
        /// Node/OS error code.
        code: &'static str,
    },
}

impl AutostartError {
    /// Returns the stable error code associated with this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AccessDenied { .. } => codes::ACCESS_DENIED,
            Self::InvalidInput(_) | Self::Parse(_) => "EINVAL",
            Self::Unavailable(_) => codes::UNAVAILABLE,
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

impl From<AutostartError> for JsError {
    fn from(error: AutostartError) -> Self {
        match error {
            AutostartError::AccessDenied { message, id } => {
                JsError::access_denied(message, "application", id)
            },
            AutostartError::InvalidInput(message) | AutostartError::Parse(message) => {
                JsError::Type(message).with_code("EINVAL")
            },
            AutostartError::Unavailable(message) => JsError::Error(message).with_code(codes::UNAVAILABLE),
            AutostartError::Io { message, code } => JsError::Error(message).with_code(code),
        }
    }
}
