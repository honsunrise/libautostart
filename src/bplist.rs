//! Safe, bounded Apple Binary Property List v00 (`bplist00`) parser for macOS LaunchAgents.

use crate::error::AutostartError;
use crate::macos::{ParsedPlistEntry, finalize_parsed_plist_entry, set_path_state};
use crate::validate::MAX_ENTRY_FILE_BYTES;

pub(crate) const BPLIST00_MAGIC: &[u8; 8] = b"bplist00";

const BPLIST_TRAILER_LEN: usize = 32;
const MAX_BPLIST_OBJECTS: usize = 65_536;
const MAX_BPLIST_DEPTH: usize = 32;
const MAX_BPLIST_VISITS: usize = 65_536;
const MAX_DECODED_STRING_BYTES: usize = 2 * 1024 * 1024;

enum BplistValue {
    Bool(bool),
    String(String),
    Array(Vec<Self>),
    Dict(Vec<(String, Self)>),
    Other,
}

struct BplistDecoder<'a> {
    bytes: &'a [u8],
    offset_table_offset: usize,
    offset_int_size: usize,
    object_ref_size: usize,
    num_objects: usize,
    visiting: Vec<bool>,
    remaining_visits: usize,
    remaining_string_bytes: usize,
}

pub(crate) fn parse_binary_plist(bytes: &[u8]) -> Result<ParsedPlistEntry, AutostartError> {
    if bytes.len() > MAX_ENTRY_FILE_BYTES {
        return Err(AutostartError::from(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!("binary plist exceeds maximum size of {MAX_ENTRY_FILE_BYTES} bytes"),
        )));
    }
    if bytes.len() < BPLIST00_MAGIC.len() + BPLIST_TRAILER_LEN || !bytes.starts_with(BPLIST00_MAGIC) {
        return Err(AutostartError::Parse("invalid or truncated bplist00 header".to_owned()));
    }

    let trailer_start = bytes.len() - BPLIST_TRAILER_LEN;
    let trailer = &bytes[trailer_start..];
    let offset_int_size = usize::from(trailer[6]);
    let object_ref_size = usize::from(trailer[7]);
    if !matches!(offset_int_size, 1 | 2 | 3 | 4 | 8) || !matches!(object_ref_size, 1 | 2 | 3 | 4 | 8) {
        return Err(AutostartError::Parse(
            "invalid offset or object reference size in bplist00 trailer".to_owned(),
        ));
    }

    let num_objects_u64 = read_be_u64(&trailer[8..16]);
    let top_object_u64 = read_be_u64(&trailer[16..24]);
    let offset_table_offset_u64 = read_be_u64(&trailer[24..32]);

    let num_objects = usize::try_from(num_objects_u64)
        .map_err(|_| AutostartError::Parse("bplist00 object count overflow".to_owned()))?;
    if num_objects == 0 || num_objects > MAX_BPLIST_OBJECTS {
        return Err(AutostartError::Parse("bplist00 object count out of allowed bounds".to_owned()));
    }
    let top_object = usize::try_from(top_object_u64)
        .map_err(|_| AutostartError::Parse("bplist00 top object index overflow".to_owned()))?;
    if top_object >= num_objects {
        return Err(AutostartError::Parse("bplist00 top object index out of range".to_owned()));
    }
    let offset_table_offset = usize::try_from(offset_table_offset_u64)
        .map_err(|_| AutostartError::Parse("bplist00 offset table offset overflow".to_owned()))?;
    if offset_table_offset < BPLIST00_MAGIC.len() || offset_table_offset > trailer_start {
        return Err(AutostartError::Parse("bplist00 offset table offset out of bounds".to_owned()));
    }
    let offset_table_len = num_objects
        .checked_mul(offset_int_size)
        .ok_or_else(|| AutostartError::Parse("bplist00 offset table size overflow".to_owned()))?;
    let offset_table_end = offset_table_offset
        .checked_add(offset_table_len)
        .ok_or_else(|| AutostartError::Parse("bplist00 offset table end overflow".to_owned()))?;
    if offset_table_end > trailer_start {
        return Err(AutostartError::Parse("bplist00 offset table overlaps trailer".to_owned()));
    }

    let mut decoder = BplistDecoder {
        bytes,
        offset_table_offset,
        offset_int_size,
        object_ref_size,
        num_objects,
        visiting: vec![false; num_objects],
        remaining_visits: MAX_BPLIST_VISITS,
        remaining_string_bytes: MAX_DECODED_STRING_BYTES,
    };

    let root = decoder.decode_object(top_object, 0)?;
    let BplistValue::Dict(entries) = root else {
        return Err(AutostartError::Parse("bplist00 root object must be a dictionary".to_owned()));
    };

    extract_launch_agent_entry(entries)
}

fn extract_launch_agent_entry(
    entries: Vec<(String, BplistValue)>,
) -> Result<ParsedPlistEntry, AutostartError> {
    let mut label: Option<String> = None;
    let mut program: Option<String> = None;
    let mut program_arguments: Vec<String> = Vec::new();
    let mut saw_program_arguments = false;
    let mut run_at_load = false;
    let mut keep_alive = false;
    let mut keep_alive_successful_exit: Option<bool> = None;
    let mut keep_alive_path_state: Vec<(String, bool)> = Vec::new();
    let mut disabled = false;

    for (key, value) in entries {
        match key.as_str() {
            "Label" => match value {
                BplistValue::String(s) => label = Some(s),
                _ => {
                    return Err(AutostartError::Parse(
                        "plist Label value must be a string element".to_owned(),
                    ));
                },
            },
            "Program" => match value {
                BplistValue::String(s) => program = Some(s),
                _ => {
                    return Err(AutostartError::Parse(
                        "plist Program value must be a string element".to_owned(),
                    ));
                },
            },
            "ProgramArguments" => {
                if saw_program_arguments {
                    return Err(AutostartError::Parse("duplicate plist ProgramArguments key".to_owned()));
                }
                saw_program_arguments = true;
                let BplistValue::Array(items) = value else {
                    return Err(AutostartError::Parse(
                        "plist ProgramArguments value must be an array element".to_owned(),
                    ));
                };
                for item in items {
                    let BplistValue::String(arg) = item else {
                        return Err(AutostartError::Parse(
                            "plist ProgramArguments array must only contain string elements".to_owned(),
                        ));
                    };
                    program_arguments.push(arg);
                }
            },
            "RunAtLoad" => {
                if let BplistValue::Bool(flag) = value {
                    run_at_load = flag;
                }
            },
            "Disabled" => {
                if let BplistValue::Bool(flag) = value {
                    disabled = flag;
                }
            },
            "KeepAlive" => match value {
                BplistValue::Bool(flag) => {
                    keep_alive = flag;
                    keep_alive_successful_exit = None;
                    keep_alive_path_state.clear();
                },
                BplistValue::Dict(ka_entries) => {
                    keep_alive = false;
                    keep_alive_successful_exit = None;
                    keep_alive_path_state.clear();
                    for (ka_key, ka_val) in ka_entries {
                        match (ka_key.as_str(), ka_val) {
                            ("SuccessfulExit", BplistValue::Bool(flag)) => {
                                keep_alive_successful_exit = Some(flag);
                            },
                            ("PathState", BplistValue::Dict(ps_entries)) => {
                                keep_alive_path_state.clear();
                                for (path, ps_val) in ps_entries {
                                    if let BplistValue::Bool(expected) = ps_val {
                                        set_path_state(&mut keep_alive_path_state, path, expected);
                                    }
                                }
                            },
                            _ => {},
                        }
                    }
                },
                _ => {},
            },
            _ => {},
        }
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

impl<'a> BplistDecoder<'a> {
    fn object_offset(&self, index: usize) -> Result<usize, AutostartError> {
        if index >= self.num_objects {
            return Err(AutostartError::Parse("bplist00 object reference out of range".to_owned()));
        }
        let start = self.offset_table_offset + index * self.offset_int_size;
        let raw = read_be_uint(&self.bytes[start..start + self.offset_int_size]);
        let offset = usize::try_from(raw)
            .map_err(|_| AutostartError::Parse("bplist00 object offset overflow".to_owned()))?;
        if offset < BPLIST00_MAGIC.len() || offset >= self.offset_table_offset {
            return Err(AutostartError::Parse(
                "bplist00 object offset out of object table bounds".to_owned(),
            ));
        }
        Ok(offset)
    }

    fn decode_object(&mut self, index: usize, depth: usize) -> Result<BplistValue, AutostartError> {
        if depth > MAX_BPLIST_DEPTH {
            return Err(AutostartError::Parse("bplist00 nesting depth exceeds limit".to_owned()));
        }
        if self.remaining_visits == 0 {
            return Err(AutostartError::Parse(
                "bplist00 object graph exceeds complexity limit".to_owned(),
            ));
        }
        self.remaining_visits -= 1;

        if index >= self.num_objects {
            return Err(AutostartError::Parse("bplist00 object reference out of range".to_owned()));
        }
        if self.visiting[index] {
            return Err(AutostartError::Parse("cycle detected in bplist00 object graph".to_owned()));
        }
        self.visiting[index] = true;
        let result = self.decode_object_inner(index, depth);
        self.visiting[index] = false;
        result
    }

    fn decode_object_inner(&mut self, index: usize, depth: usize) -> Result<BplistValue, AutostartError> {
        let pos = self.object_offset(index)?;
        let marker = self.bytes[pos];
        let kind = marker >> 4;
        let low = marker & 0x0F;
        let payload_start = pos + 1;

        match kind {
            0x0 => match low {
                0x8 => Ok(BplistValue::Bool(false)),
                0x9 => Ok(BplistValue::Bool(true)),
                _ => Err(AutostartError::Parse("unsupported primitive marker in bplist00".to_owned())),
            },
            0x1 => {
                // Integer: 1 << low bytes (1, 2, 4, 8, or 16 bytes).
                if low > 4 {
                    return Err(AutostartError::Parse("invalid integer byte width in bplist00".to_owned()));
                }
                let byte_len = 1usize << low;
                self.slice_object_bytes(payload_start, byte_len)?;
                Ok(BplistValue::Other)
            },
            0x2 => {
                // Real: 4-byte (low=2) or 8-byte (low=3) IEEE 754 float.
                if !matches!(low, 2 | 3) {
                    return Err(AutostartError::Parse("invalid real byte width in bplist00".to_owned()));
                }
                let byte_len = 1usize << low;
                self.slice_object_bytes(payload_start, byte_len)?;
                Ok(BplistValue::Other)
            },
            0x3 => {
                // Date: always 0x33 followed by 8-byte big-endian f64.
                if low != 3 {
                    return Err(AutostartError::Parse("invalid date marker in bplist00".to_owned()));
                }
                self.slice_object_bytes(payload_start, 8)?;
                Ok(BplistValue::Other)
            },
            0x4 => {
                // Binary data.
                let (len, data_start) = self.read_length(low, payload_start)?;
                self.slice_object_bytes(data_start, len)?;
                Ok(BplistValue::Other)
            },
            0x5 => {
                // ASCII string.
                let (len, data_start) = self.read_length(low, payload_start)?;
                let raw = self.slice_object_bytes(data_start, len)?;
                if !raw.is_ascii() {
                    return Err(AutostartError::Parse("non-ASCII byte in bplist00 ASCII string".to_owned()));
                }
                self.charge_string_bytes(len)?;
                let text = std::str::from_utf8(raw)
                    .map_err(|err| AutostartError::Parse(format!("invalid ASCII string: {err}")))?;
                Ok(BplistValue::String(text.to_owned()))
            },
            0x6 => {
                // UTF-16BE string (`len` UTF-16 code units).
                let (units, data_start) = self.read_length(low, payload_start)?;
                let byte_len = units
                    .checked_mul(2)
                    .ok_or_else(|| AutostartError::Parse("bplist00 UTF-16 length overflow".to_owned()))?;
                let raw = self.slice_object_bytes(data_start, byte_len)?;
                let worst_utf8_len = units
                    .checked_mul(3)
                    .ok_or_else(|| AutostartError::Parse("bplist00 UTF-16 budget overflow".to_owned()))?;
                self.charge_string_bytes(worst_utf8_len)?;
                let (pairs, _) = raw.as_chunks::<2>();
                let code_units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
                let text = String::from_utf16(&code_units)
                    .map_err(|err| AutostartError::Parse(format!("invalid UTF-16 in bplist00: {err}")))?;
                Ok(BplistValue::String(text))
            },
            0x7 => {
                // UTF-8 string.
                let (len, data_start) = self.read_length(low, payload_start)?;
                let raw = self.slice_object_bytes(data_start, len)?;
                self.charge_string_bytes(len)?;
                let text = std::str::from_utf8(raw)
                    .map_err(|err| AutostartError::Parse(format!("invalid UTF-8 in bplist00: {err}")))?;
                Ok(BplistValue::String(text.to_owned()))
            },
            0x8 => {
                // UID: (low + 1) bytes.
                let byte_len = usize::from(low) + 1;
                self.slice_object_bytes(payload_start, byte_len)?;
                Ok(BplistValue::Other)
            },
            0xA => {
                // Array.
                let (count, refs_start) = self.read_length(low, payload_start)?;
                if count > MAX_BPLIST_OBJECTS || count > self.remaining_visits {
                    return Err(AutostartError::Parse("bplist00 array exceeds object limit".to_owned()));
                }
                let refs_byte_len = count
                    .checked_mul(self.object_ref_size)
                    .ok_or_else(|| AutostartError::Parse("bplist00 array byte length overflow".to_owned()))?;
                self.slice_object_bytes(refs_start, refs_byte_len)?;
                let mut values = Vec::with_capacity(count.min(64));
                for i in 0..count {
                    let ref_pos = refs_start + i * self.object_ref_size;
                    let ref_idx =
                        usize::try_from(read_be_uint(&self.bytes[ref_pos..ref_pos + self.object_ref_size]))
                            .map_err(|_| AutostartError::Parse("bplist00 array ref overflow".to_owned()))?;
                    values.push(self.decode_object(ref_idx, depth + 1)?);
                }
                Ok(BplistValue::Array(values))
            },
            0xC => {
                // Set (validate elements, represent as Other).
                let (count, refs_start) = self.read_length(low, payload_start)?;
                if count > MAX_BPLIST_OBJECTS || count > self.remaining_visits {
                    return Err(AutostartError::Parse("bplist00 set exceeds object limit".to_owned()));
                }
                let refs_byte_len = count
                    .checked_mul(self.object_ref_size)
                    .ok_or_else(|| AutostartError::Parse("bplist00 set byte length overflow".to_owned()))?;
                self.slice_object_bytes(refs_start, refs_byte_len)?;
                for i in 0..count {
                    let ref_pos = refs_start + i * self.object_ref_size;
                    let ref_idx =
                        usize::try_from(read_be_uint(&self.bytes[ref_pos..ref_pos + self.object_ref_size]))
                            .map_err(|_| AutostartError::Parse("bplist00 set ref overflow".to_owned()))?;
                    let _ = self.decode_object(ref_idx, depth + 1)?;
                }
                Ok(BplistValue::Other)
            },
            0xD => {
                // Dictionary: `count` key refs followed by `count` value refs.
                let (count, refs_start) = self.read_length(low, payload_start)?;
                if count > MAX_BPLIST_OBJECTS || count.saturating_mul(2) > self.remaining_visits {
                    return Err(AutostartError::Parse("bplist00 dict exceeds object limit".to_owned()));
                }
                let half_len = count
                    .checked_mul(self.object_ref_size)
                    .ok_or_else(|| AutostartError::Parse("bplist00 dict byte length overflow".to_owned()))?;
                let total_len = half_len
                    .checked_mul(2)
                    .ok_or_else(|| AutostartError::Parse("bplist00 dict byte length overflow".to_owned()))?;
                self.slice_object_bytes(refs_start, total_len)?;
                let val_base = refs_start + half_len;
                let mut entries = Vec::with_capacity(count.min(64));
                for i in 0..count {
                    let key_pos = refs_start + i * self.object_ref_size;
                    let val_pos = val_base + i * self.object_ref_size;
                    let key_idx =
                        usize::try_from(read_be_uint(&self.bytes[key_pos..key_pos + self.object_ref_size]))
                            .map_err(|_| AutostartError::Parse("bplist00 dict key ref overflow".to_owned()))?;
                    let val_idx = usize::try_from(read_be_uint(
                        &self.bytes[val_pos..val_pos + self.object_ref_size],
                    ))
                    .map_err(|_| AutostartError::Parse("bplist00 dict value ref overflow".to_owned()))?;
                    let BplistValue::String(key) = self.decode_object(key_idx, depth + 1)? else {
                        return Err(AutostartError::Parse(
                            "bplist00 dictionary key must be a string".to_owned(),
                        ));
                    };
                    let val = self.decode_object(val_idx, depth + 1)?;
                    entries.push((key, val));
                }
                Ok(BplistValue::Dict(entries))
            },
            _ => Err(AutostartError::Parse("unknown object type marker in bplist00".to_owned())),
        }
    }

    fn read_length(&self, low: u8, pos: usize) -> Result<(usize, usize), AutostartError> {
        if low < 0x0F {
            return Ok((usize::from(low), pos));
        }
        if pos >= self.offset_table_offset {
            return Err(AutostartError::Parse("truncated extended length in bplist00".to_owned()));
        }
        let int_marker = self.bytes[pos];
        if (int_marker >> 4) != 0x1 {
            return Err(AutostartError::Parse(
                "bplist00 extended length must be an integer object".to_owned(),
            ));
        }
        let width_exp = int_marker & 0x0F;
        if width_exp > 3 {
            return Err(AutostartError::Parse(
                "bplist00 extended length integer width out of bounds".to_owned(),
            ));
        }
        let byte_len = 1usize << width_exp;
        let len_bytes = self.slice_object_bytes(pos + 1, byte_len)?;
        let raw_len = read_be_uint(len_bytes);
        // Per CFBinaryPList, 8-byte integer objects are signed two's complement.
        if byte_len == 8 && (raw_len as i64) < 0 {
            return Err(AutostartError::Parse("negative extended length in bplist00".to_owned()));
        }
        let len = usize::try_from(raw_len)
            .map_err(|_| AutostartError::Parse("bplist00 extended length overflow".to_owned()))?;
        if len > MAX_ENTRY_FILE_BYTES {
            return Err(AutostartError::Parse(
                "bplist00 object length exceeds maximum file size".to_owned(),
            ));
        }
        Ok((len, pos + 1 + byte_len))
    }

    fn charge_string_bytes(&mut self, bytes: usize) -> Result<(), AutostartError> {
        let Some(next) = self.remaining_string_bytes.checked_sub(bytes) else {
            return Err(AutostartError::Parse(
                "bplist00 decoded string memory exceeds budget".to_owned(),
            ));
        };
        self.remaining_string_bytes = next;
        Ok(())
    }

    fn slice_object_bytes(&self, start: usize, len: usize) -> Result<&'a [u8], AutostartError> {
        let end = start
            .checked_add(len)
            .ok_or_else(|| AutostartError::Parse("bplist00 slice bounds overflow".to_owned()))?;
        if end > self.offset_table_offset {
            return Err(AutostartError::Parse(
                "bplist00 object payload exceeds offset table start".to_owned(),
            ));
        }
        Ok(&self.bytes[start..end])
    }
}

fn read_be_u64(slice: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(slice);
    u64::from_be_bytes(buf)
}

fn read_be_uint(slice: &[u8]) -> u64 {
    let mut value = 0u64;
    for &b in slice {
        value = (value << 8) | u64::from(b);
    }
    value
}
