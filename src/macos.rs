//! macOS LaunchAgent (`~/Library/LaunchAgents/<id>.plist`) store, formatter, and parser.

use std::fs;
use std::path::{Path, PathBuf};

use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Decoder, Reader, Writer};

use crate::bplist::{BPLIST00_MAGIC, parse_binary_plist};
use crate::error::AutostartError;
use crate::validate::{
    MAX_ENTRY_FILE_BYTES, atomic_write, read_regular_file_bytes, validate_args, validate_entry_filename,
    validate_id,
};

/// Parsed representation of a macOS LaunchAgent `.plist` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPlistEntry {
    /// `Label` string.
    pub label: String,
    /// `ProgramArguments` string array.
    pub program_arguments: Vec<String>,
    /// `RunAtLoad` boolean.
    pub run_at_load: bool,
    /// Top-level boolean `KeepAlive` value (`false` when absent or non-boolean).
    pub keep_alive: bool,
    /// Direct `SuccessfulExit` boolean inside a top-level `KeepAlive` dictionary, if present.
    pub keep_alive_successful_exit: Option<bool>,
    /// Top-level boolean `Disabled` value (`false` when absent or non-boolean).
    pub disabled: bool,
    /// Direct `(path, expected_exists)` entries from a top-level `KeepAlive.PathState` dictionary.
    pub keep_alive_path_state: Vec<(String, bool)>,
}

impl ParsedPlistEntry {
    /// Returns whether this LaunchAgent is effectively enabled at login based solely on its plist
    /// (`!disabled && (run_at_load || keep_alive || keep_alive_successful_exit.is_some() || path_state_active)`).
    pub fn is_enabled(&self) -> bool {
        self.is_enabled_with_override(None)
    }

    /// Returns whether this LaunchAgent is effectively enabled given an optional launchd
    /// `print-disabled` override (`Some(true)` = disabled, `Some(false)` = enabled,
    /// `None` = fall back to plist `Disabled`).
    pub fn is_enabled_with_override(&self, launchd_disabled: Option<bool>) -> bool {
        let effectively_disabled = launchd_disabled.unwrap_or(self.disabled);
        !effectively_disabled
            && (self.run_at_load
                || self.keep_alive
                || self.keep_alive_successful_exit.is_some()
                || self
                    .keep_alive_path_state
                    .iter()
                    .any(|(path, expected)| path_definitely_exists(Path::new(path)) == Some(*expected)))
    }
}

fn path_definitely_exists(path: &Path) -> Option<bool> {
    match path.try_exists() {
        Ok(exists) => Some(exists),
        Err(err) if err.kind() == std::io::ErrorKind::NotADirectory => Some(false),
        Err(_) => None,
    }
}

/// Formats the `launchctl` GUI service target (`gui/<uid>/<label>`).
pub fn format_launchctl_service_target(uid: u32, label: &str) -> String {
    format!("gui/{uid}/{label}")
}

/// Parses the explicit disabled override for `label` from `launchctl print-disabled` output.
///
/// Returns `Some(true)` if `label` is explicitly disabled (`=> true` or `=> disabled`),
/// `Some(false)` if explicitly enabled (`=> false` or `=> enabled`), or `None` if absent.
pub fn parse_launchctl_disabled_override(output: &str, label: &str) -> Option<bool> {
    let mut in_disabled_block = false;
    let mut found = None;
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if !in_disabled_block {
            if line.starts_with("disabled services") && line.contains('{') {
                in_disabled_block = true;
            }
            continue;
        }
        if line == "}" {
            break;
        }
        let Some((lhs, rhs)) = line.split_once("=>") else {
            continue;
        };
        let key = lhs.trim();
        let Some(inner) = key.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
            continue;
        };
        if unescape_launchctl_label(inner) != label {
            continue;
        }
        match rhs.trim().trim_end_matches(';') {
            "true" | "disabled" => found = Some(true),
            "false" | "enabled" => found = Some(false),
            _ => {},
        }
    }
    found
}

fn unescape_launchctl_label(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Queries launchd's persistent disabled override for `label` in the current user's GUI domain
/// (`launchctl print-disabled gui/<uid>`).
#[cfg(target_os = "macos")]
pub(crate) fn query_launchd_disabled_override(label: &str) -> Option<bool> {
    let uid = rustix::process::getuid().as_raw();
    let domain = format!("gui/{uid}");
    let output = std::process::Command::new("/bin/launchctl")
        .args(["print-disabled", &domain])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    parse_launchctl_disabled_override(&stdout, label)
}

/// Clears launchd's explicit disabled override for `label` in the current user's GUI domain
/// (`launchctl enable gui/<uid>/<label>`).
#[cfg(target_os = "macos")]
pub(crate) fn enable_launchd_service(label: &str) -> Result<(), AutostartError> {
    let uid = rustix::process::getuid().as_raw();
    let target = format_launchctl_service_target(uid, label);
    let output = std::process::Command::new("/bin/launchctl")
        .args(["enable", &target])
        .output()
        .map_err(AutostartError::from)?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        let message = if detail.is_empty() {
            format!("launchctl enable `{target}` exited with status {}", output.status)
        } else {
            format!("launchctl enable `{target}` failed: {detail}")
        };
        return Err(AutostartError::Io { message, code: "EIO" });
    }
    Ok(())
}

/// Filesystem store managing macOS LaunchAgent `.plist` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchAgentStore {
    launch_agents_dir: PathBuf,
}

impl LaunchAgentStore {
    /// Creates a store rooted at an explicit `LaunchAgents` directory.
    pub fn with_dir(path: impl Into<PathBuf>) -> Self {
        Self {
            launch_agents_dir: path.into(),
        }
    }

    /// Resolves `$HOME/Library/LaunchAgents`.
    pub fn from_home() -> Result<Self, AutostartError> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| {
                AutostartError::Unavailable("absolute HOME is not set in environment".to_owned())
            })?;
        Ok(Self::with_dir(home.join("Library").join("LaunchAgents")))
    }

    /// Returns `<dir>/<id>.plist` after validating `id`.
    pub fn entry_path(&self, id: &str) -> Result<PathBuf, AutostartError> {
        let valid_id = validate_id(id)?;
        let file_name = format!("{valid_id}.plist");
        validate_entry_filename(&file_name)?;
        Ok(self.launch_agents_dir.join(file_name))
    }

    /// Writes `<id>.plist` atomically and returns the created file path.
    pub fn enable(
        &self,
        id: &str,
        executable: &str,
        args: &[String],
        hidden: bool,
    ) -> Result<PathBuf, AutostartError> {
        let path = self.entry_path(id)?;
        let xml = format_launch_agent_plist(id, executable, args, hidden)?;
        atomic_write(&path, xml.as_bytes())?;
        Ok(path)
    }

    /// Removes `<id>.plist` if present (idempotent).
    pub fn disable(&self, id: &str) -> Result<(), AutostartError> {
        let path = self.entry_path(id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(AutostartError::from(err)),
        }
    }

    /// Reads and parses `<id>.plist` (XML or binary `bplist00`) if present on disk.
    pub fn read_entry(&self, id: &str) -> Result<Option<(PathBuf, ParsedPlistEntry)>, AutostartError> {
        let path = self.entry_path(id)?;
        match read_regular_file_bytes(&path) {
            Ok(bytes) => {
                let parsed = parse_launch_agent_plist_bytes(&bytes)?;
                Ok(Some((path, parsed)))
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(AutostartError::from(err)),
        }
    }

    /// Returns the configured LaunchAgents directory.
    pub fn dir(&self) -> &Path {
        &self.launch_agents_dir
    }
}

/// Formats an XML property list (`plist` 1.0) for a macOS LaunchAgent.
pub fn format_launch_agent_plist(
    id: &str,
    executable: &str,
    args: &[String],
    hidden: bool,
) -> Result<String, AutostartError> {
    let valid_id = validate_id(id)?;
    if executable.trim().is_empty() || executable.contains(['\0', '\r', '\n']) {
        return Err(AutostartError::InvalidInput("autostart executable path is invalid".to_owned()));
    }
    validate_args(args)?;
    validate_xml10_text("executable", executable)?;
    for arg in args {
        validate_xml10_text("argument", arg)?;
    }

    let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(xml_err)?;
    writer
        .write_event(Event::DocType(BytesText::from_escaped(
            " plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"",
        )))
        .map_err(xml_err)?;

    let mut plist = BytesStart::new("plist");
    plist.push_attribute(("version", "1.0"));
    writer.write_event(Event::Start(plist)).map_err(xml_err)?;
    writer
        .write_event(Event::Start(BytesStart::new("dict")))
        .map_err(xml_err)?;

    write_key(&mut writer, "Label")?;
    write_string(&mut writer, valid_id)?;

    write_key(&mut writer, "ProgramArguments")?;
    writer
        .write_event(Event::Start(BytesStart::new("array")))
        .map_err(xml_err)?;
    write_string(&mut writer, executable)?;
    for arg in args {
        write_string(&mut writer, arg)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("array")))
        .map_err(xml_err)?;

    write_key(&mut writer, "RunAtLoad")?;
    writer
        .write_event(Event::Empty(BytesStart::new("true")))
        .map_err(xml_err)?;

    if hidden {
        write_key(&mut writer, "ProcessType")?;
        write_string(&mut writer, "Background")?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("dict")))
        .map_err(xml_err)?;
    writer
        .write_event(Event::End(BytesEnd::new("plist")))
        .map_err(xml_err)?;

    let bytes = writer.into_inner();
    let mut xml = String::from_utf8(bytes)
        .map_err(|err| AutostartError::Parse(format!("non-UTF8 plist output: {err}")))?;
    if !xml.ends_with('\n') {
        xml.push('\n');
    }
    Ok(xml)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlistElem {
    Plist,
    Dict,
    Array,
    Key,
    String,
    Integer,
    Real,
    Date,
    Data,
    True,
    False,
}

impl PlistElem {
    fn from_tag(tag: &[u8]) -> Result<Self, AutostartError> {
        match tag {
            b"plist" => Ok(Self::Plist),
            b"dict" => Ok(Self::Dict),
            b"array" => Ok(Self::Array),
            b"key" => Ok(Self::Key),
            b"string" => Ok(Self::String),
            b"integer" => Ok(Self::Integer),
            b"real" => Ok(Self::Real),
            b"date" => Ok(Self::Date),
            b"data" => Ok(Self::Data),
            b"true" => Ok(Self::True),
            b"false" => Ok(Self::False),
            other => Err(AutostartError::Parse(format!(
                "unsupported plist XML element `{}`",
                String::from_utf8_lossy(other)
            ))),
        }
    }

    fn allows_text(self) -> bool {
        matches!(
            self,
            Self::Key | Self::String | Self::Integer | Self::Real | Self::Date | Self::Data
        )
    }

    fn is_value(self) -> bool {
        !matches!(self, Self::Plist | Self::Key)
    }
}

/// Parses raw LaunchAgent `.plist` bytes in either Apple binary (`bplist00`) or UTF-8 XML format.
pub fn parse_launch_agent_plist_bytes(bytes: &[u8]) -> Result<ParsedPlistEntry, AutostartError> {
    if bytes.len() > MAX_ENTRY_FILE_BYTES {
        return Err(AutostartError::from(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!("plist exceeds maximum size of {MAX_ENTRY_FILE_BYTES} bytes"),
        )));
    }
    if bytes.starts_with(BPLIST00_MAGIC) {
        return parse_binary_plist(bytes);
    }
    let content = std::str::from_utf8(bytes)
        .map_err(|err| AutostartError::Parse(format!("plist entry is not valid UTF-8: {err}")))?;
    parse_launch_agent_plist(content)
}

/// Parses a LaunchAgent XML `.plist` document into [`ParsedPlistEntry`].
pub fn parse_launch_agent_plist(xml: &str) -> Result<ParsedPlistEntry, AutostartError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut elem_stack: Vec<PlistElem> = Vec::new();
    let mut dict_expect_value: Vec<bool> = Vec::new();
    let mut saw_any_event = false;
    let mut saw_xml_decl = false;
    let mut saw_doctype = false;
    let mut saw_plist_root = false;
    let mut closed_plist_root = false;
    let mut top_level_dict_count: usize = 0;
    let mut dict_depth: usize = 0;
    let mut array_depth: usize = 0;
    let mut current_top_key: Option<String> = None;
    let mut in_keep_alive_dict = false;
    let mut current_keep_alive_key: Option<String> = None;
    let mut in_keep_alive_path_state_dict = false;
    let mut current_path_state_key: Option<String> = None;
    let mut in_program_args_array = false;
    let mut in_key = false;
    let mut in_string = false;
    let mut text_buf = String::new();
    let mut scalar_buf = String::new();

    let mut label: Option<String> = None;
    let mut program: Option<String> = None;
    let mut program_arguments: Vec<String> = Vec::new();
    let mut saw_program_arguments = false;
    let mut run_at_load = false;
    let mut keep_alive = false;
    let mut keep_alive_successful_exit: Option<bool> = None;
    let mut keep_alive_path_state: Vec<(String, bool)> = Vec::new();
    let mut disabled = false;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Decl(decl)) => {
                if saw_any_event || saw_xml_decl || !elem_stack.is_empty() {
                    return Err(AutostartError::Parse(
                        "XML declaration is only allowed once at the start of plist document".to_owned(),
                    ));
                }
                validate_xml_decl(&decl)?;
                saw_xml_decl = true;
                saw_any_event = true;
            },
            Ok(Event::DocType(_)) => {
                if saw_plist_root || saw_doctype || !elem_stack.is_empty() {
                    return Err(AutostartError::Parse(
                        "DOCTYPE is only allowed once before the plist root element".to_owned(),
                    ));
                }
                saw_doctype = true;
                saw_any_event = true;
            },
            Ok(Event::Start(e)) => {
                saw_any_event = true;
                validate_xml_attributes(&e, reader.decoder())?;
                let elem = PlistElem::from_tag(e.name().as_ref())?;
                match elem_stack.last().copied() {
                    None => {
                        if elem == PlistElem::Plist && !saw_plist_root {
                            saw_plist_root = true;
                        } else {
                            return Err(AutostartError::Parse(
                                "invalid root element in plist XML".to_owned(),
                            ));
                        }
                    },
                    Some(PlistElem::Plist) => {
                        if elem != PlistElem::Dict {
                            return Err(AutostartError::Parse(
                                "plist root must contain a single top-level dict element".to_owned(),
                            ));
                        }
                        if top_level_dict_count > 0 {
                            return Err(AutostartError::Parse(
                                "plist root must not contain multiple top-level dict elements".to_owned(),
                            ));
                        }
                        top_level_dict_count += 1;
                    },
                    Some(PlistElem::Dict) => {
                        let expect_value = dict_expect_value
                            .last_mut()
                            .ok_or_else(|| AutostartError::Parse("malformed plist dict stack".to_owned()))?;
                        if elem == PlistElem::Key {
                            if *expect_value {
                                return Err(AutostartError::Parse(
                                    "dangling key without value in plist dict".to_owned(),
                                ));
                            }
                            *expect_value = true;
                        } else if elem.is_value() {
                            if !*expect_value {
                                return Err(AutostartError::Parse(
                                    "unexpected value without key in plist dict".to_owned(),
                                ));
                            }
                            *expect_value = false;
                            if dict_depth == 1 && array_depth == 0 {
                                if current_top_key.as_deref() == Some("ProgramArguments") {
                                    if elem != PlistElem::Array {
                                        return Err(AutostartError::Parse(
                                            "plist ProgramArguments value must be an array element"
                                                .to_owned(),
                                        ));
                                    }
                                    if saw_program_arguments {
                                        return Err(AutostartError::Parse(
                                            "duplicate plist ProgramArguments key".to_owned(),
                                        ));
                                    }
                                    saw_program_arguments = true;
                                }
                                if current_top_key.as_deref() == Some("Label") && elem != PlistElem::String {
                                    return Err(AutostartError::Parse(
                                        "plist Label value must be a string element".to_owned(),
                                    ));
                                }
                                if current_top_key.as_deref() == Some("Program") && elem != PlistElem::String
                                {
                                    return Err(AutostartError::Parse(
                                        "plist Program value must be a string element".to_owned(),
                                    ));
                                }
                            }
                        } else {
                            return Err(AutostartError::Parse(
                                "nested plist element is not allowed".to_owned(),
                            ));
                        }
                    },
                    Some(PlistElem::Array) => {
                        if !elem.is_value() {
                            return Err(AutostartError::Parse(
                                "unexpected non-value element inside plist array".to_owned(),
                            ));
                        }
                        if in_program_args_array
                            && dict_depth == 1
                            && array_depth == 1
                            && elem != PlistElem::String
                        {
                            return Err(AutostartError::Parse(
                                "plist ProgramArguments array must only contain string elements".to_owned(),
                            ));
                        }
                    },
                    Some(_) => {
                        return Err(AutostartError::Parse(
                            "unexpected nested XML element inside plist scalar or boolean".to_owned(),
                        ));
                    },
                }

                elem_stack.push(elem);
                match elem {
                    PlistElem::Dict => {
                        if dict_depth == 1 && array_depth == 0 {
                            if current_top_key.as_deref() == Some("KeepAlive") {
                                in_keep_alive_dict = true;
                                current_keep_alive_key = None;
                                in_keep_alive_path_state_dict = false;
                                current_path_state_key = None;
                                keep_alive = false;
                                keep_alive_successful_exit = None;
                                keep_alive_path_state.clear();
                            }
                            current_top_key = None;
                        } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            if current_keep_alive_key.as_deref() == Some("PathState") {
                                in_keep_alive_path_state_dict = true;
                                current_path_state_key = None;
                                keep_alive_path_state.clear();
                            }
                            current_keep_alive_key = None;
                        } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            current_path_state_key = None;
                        }
                        dict_depth += 1;
                        dict_expect_value.push(false);
                    },
                    PlistElem::Array => {
                        if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            current_keep_alive_key = None;
                        } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            current_path_state_key = None;
                        }
                        array_depth += 1;
                        if dict_depth == 1
                            && array_depth == 1
                            && current_top_key.as_deref() == Some("ProgramArguments")
                        {
                            in_program_args_array = true;
                        }
                    },
                    PlistElem::Key
                        if (dict_depth == 1 && array_depth == 0)
                            || (in_keep_alive_dict && dict_depth == 2 && array_depth == 0)
                            || (in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0) =>
                    {
                        in_key = true;
                        text_buf.clear();
                    },
                    PlistElem::String
                        if (dict_depth == 1 && array_depth == 0)
                            || (in_program_args_array && dict_depth == 1 && array_depth == 1) =>
                    {
                        in_string = true;
                        text_buf.clear();
                    },
                    PlistElem::Integer | PlistElem::Real | PlistElem::Date | PlistElem::Data => {
                        scalar_buf.clear();
                        if dict_depth == 1 && array_depth == 0 {
                            current_top_key = None;
                        } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            current_keep_alive_key = None;
                        } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            current_path_state_key = None;
                        }
                    },
                    PlistElem::True | PlistElem::False if dict_depth == 1 && array_depth == 0 => {
                        let flag = elem == PlistElem::True;
                        match current_top_key.as_deref() {
                            Some("RunAtLoad") => run_at_load = flag,
                            Some("Disabled") => disabled = flag,
                            Some("KeepAlive") => {
                                keep_alive = flag;
                                keep_alive_successful_exit = None;
                                keep_alive_path_state.clear();
                            },
                            _ => {},
                        }
                        current_top_key = None;
                    },
                    PlistElem::True | PlistElem::False
                        if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 =>
                    {
                        let flag = elem == PlistElem::True;
                        if current_keep_alive_key.as_deref() == Some("SuccessfulExit") {
                            keep_alive_successful_exit = Some(flag);
                        }
                        current_keep_alive_key = None;
                    },
                    PlistElem::True | PlistElem::False
                        if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 =>
                    {
                        let flag = elem == PlistElem::True;
                        if let Some(path) = current_path_state_key.take() {
                            set_path_state(&mut keep_alive_path_state, path, flag);
                        }
                    },
                    _ => {
                        if dict_depth == 1 && array_depth == 0 {
                            current_top_key = None;
                        } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            current_keep_alive_key = None;
                        } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            current_path_state_key = None;
                        }
                    },
                }
            },
            Ok(Event::Empty(e)) => {
                saw_any_event = true;
                if elem_stack.is_empty() {
                    return Err(AutostartError::Parse("empty root element in plist XML".to_owned()));
                }
                validate_xml_attributes(&e, reader.decoder())?;
                let elem = PlistElem::from_tag(e.name().as_ref())?;
                if matches!(elem, PlistElem::Integer | PlistElem::Real | PlistElem::Date) {
                    return Err(AutostartError::Parse(
                        "empty numeric or date element in plist XML".to_owned(),
                    ));
                }
                match elem_stack.last().copied() {
                    Some(PlistElem::Plist) => {
                        if elem != PlistElem::Dict {
                            return Err(AutostartError::Parse(
                                "plist root must contain a single top-level dict element".to_owned(),
                            ));
                        }
                        if top_level_dict_count > 0 {
                            return Err(AutostartError::Parse(
                                "plist root must not contain multiple top-level dict elements".to_owned(),
                            ));
                        }
                        top_level_dict_count += 1;
                    },
                    Some(PlistElem::Array) => {
                        if !elem.is_value() {
                            return Err(AutostartError::Parse(
                                "unexpected non-value element inside plist array".to_owned(),
                            ));
                        }
                        if in_program_args_array && dict_depth == 1 && array_depth == 1 {
                            if elem == PlistElem::String {
                                program_arguments.push(String::new());
                            } else {
                                return Err(AutostartError::Parse(
                                    "plist ProgramArguments array must only contain string elements"
                                        .to_owned(),
                                ));
                            }
                        }
                    },
                    Some(PlistElem::Dict) => {
                        let expect_value = dict_expect_value
                            .last_mut()
                            .ok_or_else(|| AutostartError::Parse("malformed plist dict stack".to_owned()))?;
                        if elem == PlistElem::Key {
                            if *expect_value {
                                return Err(AutostartError::Parse(
                                    "dangling key without value in plist dict".to_owned(),
                                ));
                            }
                            *expect_value = true;
                            if dict_depth == 1 && array_depth == 0 {
                                current_top_key = Some(String::new());
                            } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                                current_keep_alive_key = Some(String::new());
                            } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                                current_path_state_key = Some(String::new());
                            }
                        } else if elem.is_value() {
                            if !*expect_value {
                                return Err(AutostartError::Parse(
                                    "unexpected value without key in plist dict".to_owned(),
                                ));
                            }
                            *expect_value = false;
                            if dict_depth == 1 && array_depth == 0 {
                                if current_top_key.as_deref() == Some("ProgramArguments") {
                                    if elem != PlistElem::Array {
                                        return Err(AutostartError::Parse(
                                            "plist ProgramArguments value must be an array element"
                                                .to_owned(),
                                        ));
                                    }
                                    if saw_program_arguments {
                                        return Err(AutostartError::Parse(
                                            "duplicate plist ProgramArguments key".to_owned(),
                                        ));
                                    }
                                    saw_program_arguments = true;
                                }
                                if current_top_key.as_deref() == Some("Label") && elem != PlistElem::String {
                                    return Err(AutostartError::Parse(
                                        "plist Label value must be a string element".to_owned(),
                                    ));
                                }
                                if current_top_key.as_deref() == Some("Program") && elem != PlistElem::String
                                {
                                    return Err(AutostartError::Parse(
                                        "plist Program value must be a string element".to_owned(),
                                    ));
                                }
                                match (current_top_key.as_deref(), elem) {
                                    (Some("Label"), PlistElem::String) => label = Some(String::new()),
                                    (Some("Program"), PlistElem::String) => program = Some(String::new()),
                                    (Some("RunAtLoad"), PlistElem::True) => run_at_load = true,
                                    (Some("RunAtLoad"), PlistElem::False) => run_at_load = false,
                                    (Some("Disabled"), PlistElem::True) => disabled = true,
                                    (Some("Disabled"), PlistElem::False) => disabled = false,
                                    (Some("KeepAlive"), PlistElem::True) => {
                                        keep_alive = true;
                                        keep_alive_successful_exit = None;
                                        keep_alive_path_state.clear();
                                    },
                                    (Some("KeepAlive"), PlistElem::False) => {
                                        keep_alive = false;
                                        keep_alive_successful_exit = None;
                                        keep_alive_path_state.clear();
                                    },
                                    (Some("KeepAlive"), PlistElem::Dict) => {
                                        keep_alive = false;
                                        keep_alive_successful_exit = None;
                                        keep_alive_path_state.clear();
                                    },
                                    _ => {},
                                }
                                current_top_key = None;
                            } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                                match (current_keep_alive_key.as_deref(), elem) {
                                    (Some("SuccessfulExit"), PlistElem::True) => {
                                        keep_alive_successful_exit = Some(true);
                                    },
                                    (Some("SuccessfulExit"), PlistElem::False) => {
                                        keep_alive_successful_exit = Some(false);
                                    },
                                    (Some("PathState"), PlistElem::Dict) => keep_alive_path_state.clear(),
                                    _ => {},
                                }
                                current_keep_alive_key = None;
                            } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                                match elem {
                                    PlistElem::True => {
                                        if let Some(path) = current_path_state_key.take() {
                                            set_path_state(&mut keep_alive_path_state, path, true);
                                        }
                                    },
                                    PlistElem::False => {
                                        if let Some(path) = current_path_state_key.take() {
                                            set_path_state(&mut keep_alive_path_state, path, false);
                                        }
                                    },
                                    _ => current_path_state_key = None,
                                }
                            }
                        } else {
                            return Err(AutostartError::Parse(
                                "nested plist element is not allowed".to_owned(),
                            ));
                        }
                    },
                    _ => {
                        return Err(AutostartError::Parse(
                            "unexpected nested XML element inside plist scalar or boolean".to_owned(),
                        ));
                    },
                }
            },
            Ok(Event::Text(e)) => {
                saw_any_event = true;
                let decoded = e
                    .unescape_with(resolve_xml_entity)
                    .map_err(|err| AutostartError::Parse(format!("plist XML entity error: {err}")))?;
                validate_parsed_xml10_text(&decoded)?;
                match elem_stack.last().copied() {
                    Some(PlistElem::Integer | PlistElem::Real | PlistElem::Date | PlistElem::Data) => {
                        scalar_buf.push_str(&decoded);
                    },
                    Some(elem) if elem.allows_text() => {
                        if in_key || in_string {
                            text_buf.push_str(&decoded);
                        }
                    },
                    Some(PlistElem::True | PlistElem::False) => {
                        if !decoded.is_empty() {
                            return Err(AutostartError::Parse(
                                "unexpected content inside plist boolean element".to_owned(),
                            ));
                        }
                    },
                    _ => {
                        if !is_xml_whitespace(&decoded) {
                            return Err(AutostartError::Parse(
                                "unexpected text content outside plist scalar element".to_owned(),
                            ));
                        }
                    },
                }
            },
            Ok(Event::CData(e)) => {
                saw_any_event = true;
                let raw = std::str::from_utf8(e.as_ref())
                    .map_err(|err| AutostartError::Parse(format!("invalid UTF-8 in CDATA: {err}")))?;
                validate_parsed_xml10_text(raw)?;
                match elem_stack.last().copied() {
                    Some(PlistElem::Integer | PlistElem::Real | PlistElem::Date | PlistElem::Data) => {
                        scalar_buf.push_str(raw);
                    },
                    Some(elem) if elem.allows_text() => {
                        if in_key || in_string {
                            text_buf.push_str(raw);
                        }
                    },
                    Some(PlistElem::True | PlistElem::False) => {
                        if !raw.is_empty() {
                            return Err(AutostartError::Parse(
                                "unexpected CDATA inside plist boolean element".to_owned(),
                            ));
                        }
                    },
                    _ => {
                        if !is_xml_whitespace(raw) {
                            return Err(AutostartError::Parse(
                                "unexpected CDATA content outside plist scalar element".to_owned(),
                            ));
                        }
                    },
                }
            },
            Ok(Event::End(e)) => {
                saw_any_event = true;
                let end_elem = PlistElem::from_tag(e.name().as_ref())?;
                let popped = elem_stack
                    .pop()
                    .ok_or_else(|| AutostartError::Parse("unexpected closing tag in plist XML".to_owned()))?;
                if popped != end_elem {
                    return Err(AutostartError::Parse("mismatched closing tag in plist XML".to_owned()));
                }
                if elem_stack.is_empty() && end_elem == PlistElem::Plist {
                    closed_plist_root = true;
                }
                match end_elem {
                    PlistElem::Dict => {
                        let expect_value = dict_expect_value.pop().unwrap_or(false);
                        if expect_value {
                            return Err(AutostartError::Parse(
                                "dangling key without value in plist dict".to_owned(),
                            ));
                        }
                        if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            in_keep_alive_path_state_dict = false;
                            current_path_state_key = None;
                        }
                        if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            in_keep_alive_dict = false;
                            current_keep_alive_key = None;
                        }
                        dict_depth = dict_depth.saturating_sub(1);
                        if dict_depth == 1 && array_depth == 0 {
                            current_top_key = None;
                        } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            current_keep_alive_key = None;
                        } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            current_path_state_key = None;
                        }
                    },
                    PlistElem::Array => {
                        if dict_depth == 1 && array_depth == 1 {
                            in_program_args_array = false;
                            current_top_key = None;
                        }
                        array_depth = array_depth.saturating_sub(1);
                    },
                    PlistElem::Key if in_key => {
                        in_key = false;
                        let key = std::mem::take(&mut text_buf);
                        if dict_depth == 1 && array_depth == 0 {
                            current_top_key = Some(key);
                        } else if in_keep_alive_dict && dict_depth == 2 && array_depth == 0 {
                            current_keep_alive_key = Some(key);
                        } else if in_keep_alive_path_state_dict && dict_depth == 3 && array_depth == 0 {
                            current_path_state_key = Some(key);
                        }
                    },
                    PlistElem::String if in_string => {
                        in_string = false;
                        let value = std::mem::take(&mut text_buf);
                        if in_program_args_array {
                            program_arguments.push(value);
                        } else if current_top_key.as_deref() == Some("Label") {
                            label = Some(value);
                            current_top_key = None;
                        } else if current_top_key.as_deref() == Some("Program") {
                            program = Some(value);
                            current_top_key = None;
                        } else {
                            current_top_key = None;
                        }
                    },
                    PlistElem::Integer => {
                        let raw = std::mem::take(&mut scalar_buf);
                        if !is_valid_plist_integer(&raw) {
                            return Err(AutostartError::Parse(format!(
                                "invalid plist integer `{}`",
                                raw.trim()
                            )));
                        }
                    },
                    PlistElem::Real => {
                        let raw = std::mem::take(&mut scalar_buf);
                        if !is_valid_plist_real(&raw) {
                            return Err(AutostartError::Parse(format!(
                                "invalid plist real `{}`",
                                raw.trim()
                            )));
                        }
                    },
                    PlistElem::Date => {
                        let raw = std::mem::take(&mut scalar_buf);
                        if !is_valid_plist_date(&raw) {
                            return Err(AutostartError::Parse(format!(
                                "invalid plist date `{}`",
                                raw.trim()
                            )));
                        }
                    },
                    PlistElem::Data => {
                        let raw = std::mem::take(&mut scalar_buf);
                        if !is_valid_plist_base64(&raw) {
                            return Err(AutostartError::Parse("invalid base64 in plist data".to_owned()));
                        }
                    },
                    _ => {},
                }
            },
            Err(err) => {
                return Err(AutostartError::Parse(format!("invalid plist XML: {err}")));
            },
            _ => {
                saw_any_event = true;
            },
        }
    }

    if !saw_plist_root
        || !closed_plist_root
        || top_level_dict_count != 1
        || !elem_stack.is_empty()
        || !dict_expect_value.is_empty()
        || dict_depth != 0
        || array_depth != 0
        || in_key
        || in_string
    {
        return Err(AutostartError::Parse("truncated or unclosed plist XML document".to_owned()));
    }

    finalize_parsed_plist_entry(
        label,
        program,
        program_arguments,
        run_at_load,
        keep_alive,
        keep_alive_successful_exit,
        disabled,
        keep_alive_path_state,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_parsed_plist_entry(
    label: Option<String>,
    program: Option<String>,
    mut program_arguments: Vec<String>,
    run_at_load: bool,
    keep_alive: bool,
    keep_alive_successful_exit: Option<bool>,
    disabled: bool,
    keep_alive_path_state: Vec<(String, bool)>,
) -> Result<ParsedPlistEntry, AutostartError> {
    let label = label
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AutostartError::Parse("missing or empty plist Label".to_owned()))?;
    let valid_program = match program {
        Some(prog) => {
            if !prog.starts_with('/') || prog.trim().is_empty() || prog.contains(['\0', '\r', '\n']) {
                return Err(AutostartError::Parse(
                    "plist Program must be a non-empty absolute path".to_owned(),
                ));
            }
            Some(prog)
        },
        None => None,
    };
    if program_arguments.is_empty() {
        if let Some(prog) = valid_program {
            program_arguments.push(prog);
        } else {
            return Err(AutostartError::Parse("missing plist ProgramArguments or Program".to_owned()));
        }
    } else if valid_program.is_none() && program_arguments[0].trim().is_empty() {
        return Err(AutostartError::Parse(
            "plist ProgramArguments executable must not be empty".to_owned(),
        ));
    }

    Ok(ParsedPlistEntry {
        label,
        program_arguments,
        run_at_load,
        keep_alive,
        keep_alive_successful_exit,
        disabled,
        keep_alive_path_state,
    })
}

pub(crate) fn set_path_state(entries: &mut Vec<(String, bool)>, path: String, expected: bool) {
    if let Some(existing) = entries.iter_mut().find(|(p, _)| p == &path) {
        existing.1 = expected;
    } else {
        entries.push((path, expected));
    }
}

fn validate_xml_decl(decl: &BytesDecl<'_>) -> Result<(), AutostartError> {
    let raw: &[u8] = decl.as_ref();
    let raw_str = std::str::from_utf8(raw)
        .map_err(|err| AutostartError::Parse(format!("invalid UTF-8 in XML declaration: {err}")))?;
    if !raw_str.starts_with("xml") || raw_str.trim_end().ends_with('/') {
        return Err(AutostartError::Parse("invalid XML declaration".to_owned()));
    }
    let start = BytesStart::from_content(raw_str, 3);
    // XML 1.0 §2.8: XMLDecl ::= '<?xml' VersionInfo EncodingDecl? SDDecl? S? '?>'
    // stage: 0 = before version, 1 = saw version, 2 = saw encoding, 3 = saw standalone
    let mut stage = 0u8;
    for attr in start.attributes() {
        let attr =
            attr.map_err(|err| AutostartError::Parse(format!("invalid XML declaration attribute: {err}")))?;
        let key = attr.key.as_ref();
        let val = attr.value.as_ref();
        match key {
            b"version" if stage == 0 => {
                if !is_valid_xml_version(val) {
                    return Err(AutostartError::Parse("invalid version value in XML declaration".to_owned()));
                }
                stage = 1;
            },
            b"encoding" if stage == 1 => {
                if !is_valid_xml_encoding_name(val) {
                    return Err(AutostartError::Parse(
                        "invalid encoding value in XML declaration".to_owned(),
                    ));
                }
                stage = 2;
            },
            b"standalone" if matches!(stage, 1 | 2) => {
                if val != b"yes" && val != b"no" {
                    return Err(AutostartError::Parse(
                        "invalid standalone value in XML declaration".to_owned(),
                    ));
                }
                stage = 3;
            },
            _ => {
                return Err(AutostartError::Parse(
                    "unexpected, duplicate, or out-of-order attribute in XML declaration".to_owned(),
                ));
            },
        }
    }
    if stage == 0 {
        return Err(AutostartError::Parse(
            "XML declaration missing required version attribute".to_owned(),
        ));
    }
    Ok(())
}

fn is_valid_xml_version(value: &[u8]) -> bool {
    let Some(minor) = value.strip_prefix(b"1.") else {
        return false;
    };
    !minor.is_empty() && minor.iter().all(u8::is_ascii_digit)
}

fn is_valid_xml_encoding_name(value: &[u8]) -> bool {
    let Some((&first, rest)) = value.split_first() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && rest
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_xml_attributes(e: &BytesStart<'_>, decoder: Decoder) -> Result<(), AutostartError> {
    for attr in e.attributes() {
        let attr =
            attr.map_err(|err| AutostartError::Parse(format!("invalid plist XML attribute: {err}")))?;
        if attr.value.as_ref().contains(&b'<') {
            return Err(AutostartError::Parse("unescaped `<` in plist XML attribute value".to_owned()));
        }
        let value = attr
            .decode_and_unescape_value_with(decoder, resolve_xml_entity)
            .map_err(|err| AutostartError::Parse(format!("invalid plist XML attribute value: {err}")))?;
        validate_parsed_xml10_text(&value)?;
    }
    Ok(())
}

fn validate_xml10_text(field: &str, value: &str) -> Result<(), AutostartError> {
    if value.chars().all(is_xml10_char) {
        Ok(())
    } else {
        Err(AutostartError::InvalidInput(format!(
            "autostart {field} contains characters disallowed in XML 1.0"
        )))
    }
}

fn validate_parsed_xml10_text(value: &str) -> Result<(), AutostartError> {
    if value.chars().all(is_xml10_char) {
        Ok(())
    } else {
        Err(AutostartError::Parse(
            "plist XML contains characters disallowed in XML 1.0".to_owned(),
        ))
    }
}

fn is_xml_whitespace(text: &str) -> bool {
    text.chars().all(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'))
}

fn is_valid_plist_integer(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|ch: char| matches!(ch, ' ' | '\t' | '\r' | '\n'));
    let (negative, rest) = if let Some(s) = trimmed.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = trimmed.strip_prefix('+') {
        (false, s)
    } else {
        (false, trimmed)
    };
    let (radix, digits) = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        (16, hex)
    } else {
        (10, rest)
    };
    if digits.is_empty() {
        return false;
    }
    let valid_digit = |b: u8| {
        if radix == 16 {
            b.is_ascii_hexdigit()
        } else {
            b.is_ascii_digit()
        }
    };
    if !digits.bytes().all(valid_digit) {
        return false;
    }
    let Ok(magnitude) = u64::from_str_radix(digits, radix) else {
        return false;
    };
    if negative {
        magnitude <= i64::MIN.unsigned_abs()
    } else {
        true
    }
}

fn is_valid_plist_real(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|ch: char| matches!(ch, ' ' | '\t' | '\r' | '\n'));
    !trimmed.is_empty() && trimmed.parse::<f64>().is_ok()
}

fn is_valid_plist_date(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|ch: char| matches!(ch, ' ' | '\t' | '\r' | '\n'));
    let bytes = trimmed.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    let parse_num = |slice: &str| -> Option<u32> {
        if !slice.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        slice.parse::<u32>().ok()
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        parse_num(&trimmed[0..4]),
        parse_num(&trimmed[5..7]),
        parse_num(&trimmed[8..10]),
        parse_num(&trimmed[11..13]),
        parse_num(&trimmed[14..16]),
        parse_num(&trimmed[17..19]),
    ) else {
        return false;
    };
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

fn is_valid_plist_base64(raw: &str) -> bool {
    let stripped: Vec<u8> = raw
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .collect();
    if !stripped.len().is_multiple_of(4) {
        return false;
    }
    let pad = stripped.iter().rev().take_while(|&&b| b == b'=').count();
    if pad > 2 {
        return false;
    }
    let body = &stripped[..stripped.len() - pad];
    body.iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

fn is_xml10_char(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
    )
}

fn write_key(writer: &mut Writer<Vec<u8>>, key: &str) -> Result<(), AutostartError> {
    writer
        .write_event(Event::Start(BytesStart::new("key")))
        .map_err(xml_err)?;
    writer
        .write_event(Event::Text(BytesText::new(key)))
        .map_err(xml_err)?;
    writer
        .write_event(Event::End(BytesEnd::new("key")))
        .map_err(xml_err)
}

fn write_string(writer: &mut Writer<Vec<u8>>, value: &str) -> Result<(), AutostartError> {
    writer
        .write_event(Event::Start(BytesStart::new("string")))
        .map_err(xml_err)?;
    writer
        .write_event(Event::Text(BytesText::new(value)))
        .map_err(xml_err)?;
    writer
        .write_event(Event::End(BytesEnd::new("string")))
        .map_err(xml_err)
}

fn xml_err(err: std::io::Error) -> AutostartError {
    AutostartError::Parse(format!("failed to serialize plist XML: {err}"))
}
