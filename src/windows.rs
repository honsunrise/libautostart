//! Windows Registry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`) autostart helpers.

use crate::error::AutostartError;
use crate::validate::{validate_args, validate_id};

/// Registry subkey path under `HKEY_CURRENT_USER`.
pub const WINDOWS_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Registry subkey under `HKEY_CURRENT_USER` storing Windows Startup Apps / Task Manager approval marks.
pub const WINDOWS_STARTUP_APPROVED_RUN_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// 12-byte `REG_BINARY` value written to `StartupApproved\Run` to re-enable an explicitly disabled entry.
pub const WINDOWS_STARTUP_APPROVED_ENABLED_MARK: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// Maximum command line length (in UTF-16 code units) supported by Windows Run registry entries.
pub const WINDOWS_RUN_MAX_COMMAND_UTF16_UNITS: usize = 260;

/// Interprets a `REG_BINARY` payload from `Explorer\StartupApproved\Run`.
///
/// An odd first byte (`0x03`, `0x07`, ...) marks the entry as disabled by the user in Settings or
/// Task Manager; a missing, empty, or even first byte (`0x02`, `0x06`, ...) is treated as approved.
pub fn is_windows_startup_approved(mark: Option<&[u8]>) -> bool {
    !matches!(mark, Some([first, ..]) if first & 1 == 1)
}

/// Formats an executable path and argument list as a Windows command line string.
pub fn format_windows_command(executable: &str, args: &[String]) -> Result<String, AutostartError> {
    if executable.trim().is_empty() || executable.contains(['\0', '\r', '\n', '"']) {
        return Err(AutostartError::InvalidInput("autostart executable path is invalid".to_owned()));
    }
    validate_args(args)?;

    let mut out = quote_windows_arg(executable);
    for arg in args {
        out.push(' ');
        out.push_str(&quote_windows_arg(arg));
    }
    Ok(out)
}

/// Validates and formats a Windows Run value entry (`value_name`, `command_line`).
pub fn prepare_windows_entry(
    id: &str,
    executable: &str,
    args: &[String],
) -> Result<(String, String), AutostartError> {
    let valid_id = validate_id(id)?;
    let cmd = format_windows_command(executable, args)?;
    let utf16_len = cmd.encode_utf16().count();
    if utf16_len > WINDOWS_RUN_MAX_COMMAND_UTF16_UNITS {
        return Err(AutostartError::InvalidInput(format!(
            "Windows Run command line length ({utf16_len} UTF-16 code units) exceeds the {WINDOWS_RUN_MAX_COMMAND_UTF16_UNITS}-unit limit"
        )));
    }
    Ok((valid_id.to_owned(), cmd))
}

/// Returns `true` when raw little-endian UTF-16 registry bytes contain a non-empty,
/// non-whitespace command string before the first NUL terminator.
#[cfg(any(windows, test))]
fn is_non_empty_utf16_command(bytes: &[u8]) -> bool {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .take_while(|&unit| unit != 0);
    char::decode_utf16(units).any(|decoded| match decoded {
        Ok(ch) => !ch.is_whitespace(),
        Err(_) => true,
    })
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
            quoted.push('"');
            backslashes = 0;
        } else {
            quoted.push_str(&"\\".repeat(backslashes));
            quoted.push(ch);
            backslashes = 0;
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// Resolves Windows `(enabled, entry_path)` given whether a valid `Run` registry value exists
/// and the optional `StartupApproved\Run` binary payload.
///
/// Preserves the concrete `HKCU\...\Run\<id>` entry path whenever the `Run` value exists, even if
/// `StartupApproved\Run` currently marks the entry disabled.
pub fn resolve_windows_entry_status(
    id: &str,
    has_run_entry: bool,
    startup_approved_mark: Option<&[u8]>,
) -> (bool, Option<String>) {
    if !has_run_entry {
        return (false, None);
    }
    let enabled = is_windows_startup_approved(startup_approved_mark);
    let entry_path = format!("HKCU\\{WINDOWS_RUN_SUBKEY}\\{id}");
    (enabled, Some(entry_path))
}

/// Windows Registry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`) backend.
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod registry {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_EXPAND_SZ, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    use super::{
        WINDOWS_RUN_SUBKEY, WINDOWS_STARTUP_APPROVED_ENABLED_MARK, WINDOWS_STARTUP_APPROVED_RUN_SUBKEY,
        is_non_empty_utf16_command, is_windows_startup_approved, prepare_windows_entry,
    };
    use crate::error::AutostartError;
    use crate::validate::validate_id;

    fn to_wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(Some(0)).collect()
    }

    fn win32_err(status: u32) -> AutostartError {
        AutostartError::from(std::io::Error::from_raw_os_error(status as i32))
    }

    struct KeyGuard(HKEY);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was successfully opened by `RegOpenKeyExW` or `RegCreateKeyExW`.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    /// Writes `id = command` into `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
    pub fn enable(id: &str, executable: &str, args: &[String]) -> Result<(), AutostartError> {
        let (name, cmd) = prepare_windows_entry(id, executable, args)?;
        let subkey_w = to_wide(WINDOWS_RUN_SUBKEY);
        let name_w = to_wide(&name);
        let cmd_w = to_wide(&cmd);

        let mut hkey: HKEY = std::ptr::null_mut();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_err(status));
        }
        let _guard = KeyGuard(hkey);

        let byte_len = u32::try_from(cmd_w.len() * std::mem::size_of::<u16>())
            .map_err(|_| AutostartError::InvalidInput("command line too long".to_owned()))?;
        // SAFETY: `name_w` and `cmd_w` are valid NUL-terminated UTF-16 buffers for `byte_len` bytes.
        let write_status = unsafe {
            RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_SZ, cmd_w.as_ptr().cast::<u8>(), byte_len)
        };
        if write_status != ERROR_SUCCESS {
            return Err(win32_err(write_status));
        }

        // If Windows StartupApproved explicitly marks this entry disabled, re-enable it.
        let mark = read_startup_approved_mark(&name_w)?;
        if !is_windows_startup_approved(mark.as_deref()) {
            write_startup_approved_enabled(&name_w)?;
        }
        Ok(())
    }

    fn write_startup_approved_enabled(name_w: &[u16]) -> Result<(), AutostartError> {
        let approved_subkey_w = to_wide(WINDOWS_STARTUP_APPROVED_RUN_SUBKEY);
        let mut hkey: HKEY = std::ptr::null_mut();
        // SAFETY: `approved_subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                approved_subkey_w.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_err(status));
        }
        let _guard = KeyGuard(hkey);

        let mark = WINDOWS_STARTUP_APPROVED_ENABLED_MARK;
        // SAFETY: `name_w` is NUL-terminated UTF-16 and `mark` is a valid 12-byte buffer.
        let write_status =
            unsafe { RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_BINARY, mark.as_ptr(), mark.len() as u32) };
        if write_status != ERROR_SUCCESS {
            return Err(win32_err(write_status));
        }
        Ok(())
    }

    /// Removes `id` from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (idempotent).
    pub fn disable(id: &str) -> Result<(), AutostartError> {
        let valid_id = validate_id(id)?;
        let subkey_w = to_wide(WINDOWS_RUN_SUBKEY);
        let name_w = to_wide(valid_id);
        let mut hkey: HKEY = std::ptr::null_mut();

        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            return Err(win32_err(status));
        }
        let _guard = KeyGuard(hkey);

        // SAFETY: `name_w` is NUL-terminated UTF-16.
        let del_status = unsafe { RegDeleteValueW(hkey, name_w.as_ptr()) };
        if del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(win32_err(del_status))
        }
    }

    /// Queries `(has_valid_run_value, is_enabled)` for `id`.
    ///
    /// `has_valid_run_value` is `true` when `HKCU\...\Run\<id>` holds a non-empty `REG_SZ` or
    /// `REG_EXPAND_SZ` command; `is_enabled` additionally requires that `StartupApproved\Run`
    /// does not mark `id` disabled.
    pub(crate) fn query_status(id: &str) -> Result<(bool, bool), AutostartError> {
        let valid_id = validate_id(id)?;
        let subkey_w = to_wide(WINDOWS_RUN_SUBKEY);
        let name_w = to_wide(valid_id);
        let mut hkey: HKEY = std::ptr::null_mut();

        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok((false, false));
        }
        if status != ERROR_SUCCESS {
            return Err(win32_err(status));
        }
        let _guard = KeyGuard(hkey);

        if !query_enabled_value(hkey, &name_w)? {
            return Ok((false, false));
        }

        let mark = read_startup_approved_mark(&name_w)?;
        Ok((true, is_windows_startup_approved(mark.as_deref())))
    }

    /// Checks whether `id` holds a non-empty `REG_SZ` or `REG_EXPAND_SZ` command string under
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` and is not marked disabled under
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run`.
    pub fn is_enabled(id: &str) -> Result<bool, AutostartError> {
        query_status(id).map(|(_, enabled)| enabled)
    }

    fn read_startup_approved_mark(name_w: &[u16]) -> Result<Option<Vec<u8>>, AutostartError> {
        let approved_subkey_w = to_wide(WINDOWS_STARTUP_APPROVED_RUN_SUBKEY);
        let mut hkey: HKEY = std::ptr::null_mut();
        // SAFETY: `approved_subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, approved_subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey)
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(win32_err(status));
        }
        let _guard = KeyGuard(hkey);

        let mut value_type = 0u32;
        let mut size = 0u32;
        // SAFETY: querying value type and byte length with a null data buffer is documented by Win32.
        let query = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut value_type,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if query == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if query != ERROR_SUCCESS {
            return Err(win32_err(query));
        }
        if value_type != REG_BINARY {
            return Ok(None);
        }
        if size == 0 {
            return Ok(Some(Vec::new()));
        }

        let mut buf = vec![0u8; size as usize];
        for _ in 0..4 {
            let mut read_type = 0u32;
            let mut read_size = u32::try_from(buf.len())
                .map_err(|_| AutostartError::Parse("registry value exceeds u32 size".to_owned()))?;
            // SAFETY: `name_w` is NUL-terminated UTF-16 and `buf` has capacity for `read_size` bytes.
            let read_status = unsafe {
                RegQueryValueExW(
                    hkey,
                    name_w.as_ptr(),
                    std::ptr::null(),
                    &mut read_type,
                    buf.as_mut_ptr(),
                    &mut read_size,
                )
            };
            match read_status {
                ERROR_SUCCESS => {
                    if read_type != REG_BINARY {
                        return Ok(None);
                    }
                    buf.truncate(read_size as usize);
                    return Ok(Some(buf));
                },
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => {
                    buf.resize(read_size as usize, 0);
                },
                other => return Err(win32_err(other)),
            }
        }
        Err(win32_err(ERROR_MORE_DATA))
    }

    /// Queries an already-opened registry key handle for a valid non-empty string command value.
    pub(crate) fn query_enabled_value(hkey: HKEY, name_w: &[u16]) -> Result<bool, AutostartError> {
        let mut value_type = 0u32;
        let mut size = 0u32;
        // SAFETY: querying value type and byte length with a null data buffer is documented by Win32.
        let query = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut value_type,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if query == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if query != ERROR_SUCCESS {
            return Err(win32_err(query));
        }
        if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
            return Ok(false);
        }
        if size == 0 {
            return Ok(false);
        }

        let mut buf = vec![0u8; size as usize];
        for _ in 0..4 {
            let mut read_type = 0u32;
            let mut read_size = u32::try_from(buf.len())
                .map_err(|_| AutostartError::Parse("registry value exceeds u32 size".to_owned()))?;
            // SAFETY: `name_w` is NUL-terminated UTF-16 and `buf` has capacity for `read_size` bytes.
            let read_status = unsafe {
                RegQueryValueExW(
                    hkey,
                    name_w.as_ptr(),
                    std::ptr::null(),
                    &mut read_type,
                    buf.as_mut_ptr(),
                    &mut read_size,
                )
            };
            match read_status {
                ERROR_SUCCESS => {
                    if read_type != REG_SZ && read_type != REG_EXPAND_SZ {
                        return Ok(false);
                    }
                    return Ok(is_non_empty_utf16_command(&buf[..read_size as usize]));
                },
                ERROR_FILE_NOT_FOUND => return Ok(false),
                ERROR_MORE_DATA => {
                    buf.resize(read_size as usize, 0);
                },
                other => return Err(win32_err(other)),
            }
        }
        Err(win32_err(ERROR_MORE_DATA))
    }
}

#[cfg(test)]
mod tests {
    use super::is_non_empty_utf16_command;

    fn utf16le_bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn utf16_registry_command_validator_handles_empty_whitespace_nul_and_valid_values() {
        assert!(!is_non_empty_utf16_command(&[]));
        assert!(!is_non_empty_utf16_command(&[0x41]));
        assert!(!is_non_empty_utf16_command(&utf16le_bytes("\0")));
        assert!(!is_non_empty_utf16_command(&utf16le_bytes("   \t\r\n\0")));
        assert!(!is_non_empty_utf16_command(&utf16le_bytes("\0C:\\app.exe\0")));
        assert!(is_non_empty_utf16_command(&utf16le_bytes("C:\\app.exe\0")));
        assert!(is_non_empty_utf16_command(&utf16le_bytes("C:\\app.exe")));
        assert!(is_non_empty_utf16_command(&utf16le_bytes("🚀\0")));
    }
}
