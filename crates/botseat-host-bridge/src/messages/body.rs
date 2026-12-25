//! Pure Rust data-only decoder for macOS Messages `attributedBody` blobs, Apple-epoch timestamps,
//! ISO-8601 offset validation, and attachment wire metadata (`FP-093`).
//!
//! Supports:
//! 1. NeXT/Foundation `typedstream` (`streamtyped` / `typedstream` v4) binary archives — extracts
//!    plain text, `__kIMMentionConfirmedMention`, and `__kIMMessagePartAttributeName` runs.
//! 2. Apple `bplist00` keyed archives — extracts `NS.string` / `NSString` / `NSAttributedString`.
//! 3. Bounded byte-scan fallback (`0x01 0x2B` ... `0x86 0x84`) marking `fallback: true`.
//!
//! Zero Objective-C class instantiation; unknown classes are skipped structurally.

use std::collections::BTreeMap;
use std::path::Path;

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Milliseconds between Unix epoch (1970-01-01) and Apple Cocoa epoch (2001-01-01).
pub const APPLE_EPOCH_MS: i64 = 978_307_200_000;

/// Maximum hex string length accepted for an `attributedBody` blob (8M hex chars = 4 MiB).
const MAX_ATTRIBUTED_BODY_HEX_LEN: usize = 8_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRun {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBody {
    pub text: String,
    pub runs: Vec<MessageRun>,
    /// True only when structured `typedstream` decoding failed and text came from keyed archive or byte scan.
    pub fallback: bool,
}

fn strip_placeholders(s: &str) -> String {
    s.replace('\u{FFFC}', "")
}

// =============================================================================
// Pure Rust typedstream (NSArchiver "streamtyped" / "typedstream" v4) Reader
// =============================================================================

const TAG_INTEGER_2: i8 = -127;
const TAG_INTEGER_4: i8 = -126;
const TAG_FLOATING_POINT: i8 = -125;
const TAG_NEW: i8 = -124;
const TAG_NIL: i8 = -123;
const TAG_END_OF_OBJECT: i8 = -122;
const FIRST_TAG: i8 = -128;
const LAST_TAG: i8 = -111;
const REFERENCE_BASE: i64 = (LAST_TAG as i64) + 1;

#[derive(Debug, Clone)]
struct ArchivedClass {
    name: String,
    version: i64,
    #[allow(dead_code)]
    superclass: Option<Box<ArchivedClass>>,
}

#[derive(Debug, Clone)]
struct AttrRunRaw {
    start_utf16: usize,
    len_utf16: usize,
    attributes: BTreeMap<String, TsValue>,
}

#[derive(Debug, Clone)]
enum TsValue {
    Nil,
    Int(i64),
    Float(#[allow(dead_code)] f64),
    Bytes(Vec<u8>),
    Str(String),
    AttributedString {
        string: String,
        runs: Vec<AttrRunRaw>,
    },
    Dict(Vec<(TsValue, TsValue)>),
    List(#[allow(dead_code)] Vec<TsValue>),
    Class(ArchivedClass),
    Opaque(#[allow(dead_code)] String),
}

impl TsValue {
    fn as_string(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            Self::AttributedString { string, .. } => Some(string.as_str()),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }
}

fn split_encodings(encoding: &str) -> Result<Vec<String>, &'static str> {
    let bytes = encoding.as_bytes();
    let mut parts = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let open = bytes[i];
        let close = match open {
            b'[' => b']',
            b'{' => b'}',
            b'(' => b')',
            _ => {
                parts.push((open as char).to_string());
                i += 1;
                continue;
            }
        };
        let mut depth = 0usize;
        let mut j = i;
        while j < bytes.len() {
            if bytes[j] == open {
                depth += 1;
            } else if bytes[j] == close {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            j += 1;
        }
        if depth != 0 || j >= bytes.len() {
            return Err("Unbalanced type encoding");
        }
        parts.push(encoding[i..=j].to_owned());
        i = j + 1;
    }
    Ok(parts)
}

fn struct_fields(encoding: &str) -> Result<Vec<String>, &'static str> {
    if encoding.len() < 2 {
        return Ok(Vec::new());
    }
    let inner = &encoding[1..encoding.len() - 1];
    match inner.find('=') {
        Some(eq) => split_encodings(&inner[eq + 1..]),
        None => Ok(Vec::new()),
    }
}

struct TypedStreamReader<'a> {
    data: &'a [u8],
    pos: usize,
    little_endian: bool,
    strings: Vec<Vec<u8>>,
    objects: Vec<TsValue>,
    depth: usize,
}

impl<'a> TypedStreamReader<'a> {
    fn new(data: &'a [u8]) -> Result<Self, &'static str> {
        let mut reader = Self {
            data,
            pos: 0,
            little_endian: false,
            strings: Vec::new(),
            objects: Vec::new(),
            depth: 0,
        };
        let version = reader.read_integer(false, None)?;
        let sig_len = reader.read_integer(false, None)?;
        if version != 4 || sig_len != 11 {
            return Err("Unsupported typedstream header");
        }
        let sig = reader.exact(11)?;
        if sig == b"streamtyped" {
            reader.little_endian = true;
        } else if sig != b"typedstream" {
            return Err("Unsupported typedstream signature");
        }
        let _system_version = reader.read_integer(false, None)?;
        Ok(reader)
    }

    fn done(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn exact(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self.pos.checked_add(len).ok_or("Typedstream overflow")?;
        if end > self.data.len() {
            return Err("Truncated typedstream");
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn head(&mut self, supplied: Option<i8>) -> Result<i8, &'static str> {
        match supplied {
            Some(h) => Ok(h),
            None => Ok(self.exact(1)?[0] as i8),
        }
    }

    fn read_integer(&mut self, signed: bool, supplied: Option<i8>) -> Result<i64, &'static str> {
        let h = self.head(supplied)?;
        if !(FIRST_TAG..=LAST_TAG).contains(&h) {
            return Ok(if signed {
                h as i64
            } else {
                (h as u8) as i64
            });
        }
        match h {
            TAG_INTEGER_2 => {
                let b = self.exact(2)?;
                let arr = [b[0], b[1]];
                Ok(match (signed, self.little_endian) {
                    (true, true) => i16::from_le_bytes(arr) as i64,
                    (true, false) => i16::from_be_bytes(arr) as i64,
                    (false, true) => u16::from_le_bytes(arr) as i64,
                    (false, false) => u16::from_be_bytes(arr) as i64,
                })
            }
            TAG_INTEGER_4 => {
                let b = self.exact(4)?;
                let arr = [b[0], b[1], b[2], b[3]];
                Ok(match (signed, self.little_endian) {
                    (true, true) => i32::from_le_bytes(arr) as i64,
                    (true, false) => i32::from_be_bytes(arr) as i64,
                    (false, true) => u32::from_le_bytes(arr) as i64,
                    (false, false) => u32::from_be_bytes(arr) as i64,
                })
            }
            _ => Err("Unexpected typedstream integer tag"),
        }
    }

    fn read_real(&mut self, size: usize) -> Result<f64, &'static str> {
        let h = self.head(None)?;
        if h != TAG_FLOATING_POINT {
            return Ok(self.read_integer(true, Some(h))? as f64);
        }
        let b = self.exact(size)?;
        if size == 4 {
            let arr = [b[0], b[1], b[2], b[3]];
            Ok(if self.little_endian {
                f32::from_le_bytes(arr) as f64
            } else {
                f32::from_be_bytes(arr) as f64
            })
        } else {
            let arr = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
            Ok(if self.little_endian {
                f64::from_le_bytes(arr)
            } else {
                f64::from_be_bytes(arr)
            })
        }
    }

    fn read_unshared(&mut self, supplied: Option<i8>) -> Result<Option<Vec<u8>>, &'static str> {
        let h = self.head(supplied)?;
        if h == TAG_NIL {
            return Ok(None);
        }
        let len = self.read_integer(false, Some(h))?;
        if len < 0 {
            return Err("Negative unshared length");
        }
        Ok(Some(self.exact(len as usize)?.to_vec()))
    }

    fn read_shared(&mut self, supplied: Option<i8>) -> Result<Option<Vec<u8>>, &'static str> {
        let h = self.head(supplied)?;
        if h == TAG_NIL {
            return Ok(None);
        }
        if h == TAG_NEW {
            let val = self.read_unshared(None)?.ok_or("Nil shared string")?;
            self.strings.push(val.clone());
            return Ok(Some(val));
        }
        let idx = self.read_integer(true, Some(h))? - REFERENCE_BASE;
        if idx < 0 || (idx as usize) >= self.strings.len() {
            return Err("Dangling shared string reference");
        }
        Ok(Some(self.strings[idx as usize].clone()))
    }

    fn read_reference(&mut self, h: i8) -> Result<TsValue, &'static str> {
        let idx = self.read_integer(true, Some(h))? - REFERENCE_BASE;
        if idx < 0 || (idx as usize) >= self.objects.len() {
            return Err("Dangling object reference");
        }
        Ok(self.objects[idx as usize].clone())
    }

    fn read_group(
        &mut self,
        supplied: Option<i8>,
        expected: Option<&str>,
    ) -> Result<Vec<TsValue>, &'static str> {
        let enc_bytes = self.read_shared(supplied)?.ok_or("Nil type encoding")?;
        let encoding: String = enc_bytes.iter().map(|&b| b as char).collect();
        if let Some(exp) = expected
            && encoding != exp
        {
            return Err("Unexpected type encoding");
        }
        let parts = split_encodings(&encoding)?;
        let mut out = Vec::with_capacity(parts.len());
        for part in parts {
            out.push(self.read_value(&part)?);
        }
        Ok(out)
    }

    fn read_only(&mut self, expected: &str) -> Result<TsValue, &'static str> {
        let mut vals = self.read_group(None, Some(expected))?;
        if vals.is_empty() {
            return Err("Empty group");
        }
        Ok(vals.remove(0))
    }

    fn read_value(&mut self, encoding: &str) -> Result<TsValue, &'static str> {
        if self.depth > 128 {
            return Err("Typedstream nesting limit exceeded");
        }
        self.depth += 1;
        let res = self.read_value_inner(encoding);
        self.depth -= 1;
        res
    }

    fn read_value_inner(&mut self, encoding: &str) -> Result<TsValue, &'static str> {
        let first = encoding.as_bytes().first().copied().ok_or("Empty encoding")?;
        match first {
            b'C' | b'B' => Ok(TsValue::Int(self.exact(1)?[0] as i64)),
            b'c' => Ok(TsValue::Int((self.exact(1)?[0] as i8) as i64)),
            b'S' | b'I' | b'L' | b'Q' => Ok(TsValue::Int(self.read_integer(false, None)?)),
            b's' | b'i' | b'l' | b'q' => Ok(TsValue::Int(self.read_integer(true, None)?)),
            b'f' => Ok(TsValue::Float(self.read_real(4)?)),
            b'd' => Ok(TsValue::Float(self.read_real(8)?)),
            b'*' => {
                let h = self.head(None)?;
                if h == TAG_NIL {
                    return Ok(TsValue::Nil);
                }
                if h != TAG_NEW {
                    return self.read_reference(h);
                }
                let raw = self.read_shared(None)?.ok_or("Nil C string")?;
                let s: String = raw.iter().map(|&b| b as char).collect();
                let val = TsValue::Str(s);
                self.objects.push(val.clone());
                Ok(val)
            }
            b'%' | b':' => match self.read_shared(None)? {
                Some(raw) => Ok(TsValue::Str(raw.iter().map(|&b| b as char).collect())),
                None => Ok(TsValue::Nil),
            },
            b'+' => match self.read_unshared(None)? {
                Some(bytes) => Ok(TsValue::Bytes(bytes)),
                None => Ok(TsValue::Nil),
            },
            b'#' => match self.read_archived_class(None)? {
                Some(c) => Ok(TsValue::Class(c)),
                None => Ok(TsValue::Nil),
            },
            b'@' => self.read_object(),
            b'!' => Ok(TsValue::Nil),
            b'[' => {
                let inner = encoding
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .ok_or("Invalid array encoding")?;
                let digit_end = inner
                    .bytes()
                    .position(|b| !b.is_ascii_digit())
                    .ok_or("Invalid array encoding")?;
                if digit_end == 0 {
                    return Err("Invalid array encoding");
                }
                let count: usize = inner[..digit_end]
                    .parse()
                    .map_err(|_| "Invalid array length")?;
                let elem = &inner[digit_end..];
                if elem == "c" || elem == "C" {
                    Ok(TsValue::Bytes(self.exact(count)?.to_vec()))
                } else {
                    if count > 100_000 {
                        return Err("Array count exceeds limit");
                    }
                    let mut items = Vec::with_capacity(count.min(1024));
                    for _ in 0..count {
                        items.push(self.read_value(elem)?);
                    }
                    Ok(TsValue::List(items))
                }
            }
            b'{' => {
                let fields = struct_fields(encoding)?;
                let mut items = Vec::with_capacity(fields.len());
                for f in fields {
                    items.push(self.read_value(&f)?);
                }
                Ok(TsValue::List(items))
            }
            _ => Err("Unsupported type encoding"),
        }
    }

    fn read_archived_class(
        &mut self,
        supplied: Option<i8>,
    ) -> Result<Option<ArchivedClass>, &'static str> {
        let mut h = self.head(supplied)?;
        let mut chain: Vec<(String, i64)> = Vec::new();
        while h == TAG_NEW {
            let name_bytes = self.read_shared(None)?.ok_or("Nil class name")?;
            let name: String = name_bytes.iter().map(|&b| b as char).collect();
            let version = self.read_integer(true, None)?;
            chain.push((name, version));
            h = self.head(None)?;
        }
        let mut superclass = if h == TAG_NIL {
            None
        } else {
            match self.read_reference(h)? {
                TsValue::Class(c) => Some(c),
                _ => return Err("Expected class reference"),
            }
        };
        let mut built = Vec::with_capacity(chain.len());
        for (name, version) in chain.into_iter().rev() {
            let cls = ArchivedClass {
                name,
                version,
                superclass: superclass.map(Box::new),
            };
            superclass = Some(cls.clone());
            built.push(cls);
        }
        // Push top-most class first to match NSArchiver object table order
        for cls in built.into_iter().rev() {
            self.objects.push(TsValue::Class(cls));
        }
        Ok(superclass)
    }

    fn read_object(&mut self) -> Result<TsValue, &'static str> {
        let h = self.head(None)?;
        if h == TAG_NIL {
            return Ok(TsValue::Nil);
        }
        if h != TAG_NEW {
            return self.read_reference(h);
        }
        let slot_idx = self.objects.len();
        self.objects.push(TsValue::Nil);
        let cls = self
            .read_archived_class(None)?
            .ok_or("Object without a class")?;
        let val = self.initialize_object(&cls)?;
        self.objects[slot_idx] = val.clone();
        Ok(val)
    }

    fn expect_end(&mut self) -> Result<(), &'static str> {
        if self.head(None)? != TAG_END_OF_OBJECT {
            return Err("Expected end of object");
        }
        Ok(())
    }

    fn initialize_object(&mut self, cls: &ArchivedClass) -> Result<TsValue, &'static str> {
        let require_version = |wanted: i64| -> Result<(), &'static str> {
            if cls.version != wanted {
                Err("Unsupported class version")
            } else {
                Ok(())
            }
        };

        match cls.name.as_str() {
            "NSString" | "NSMutableString" => {
                require_version(1)?;
                let raw = match self.read_only("+")? {
                    TsValue::Bytes(b) => b,
                    _ => return Err("String without bytes"),
                };
                self.expect_end()?;
                let text = String::from_utf8_lossy(&raw).into_owned();
                Ok(TsValue::Str(text))
            }
            "NSAttributedString" | "NSMutableAttributedString" => {
                require_version(0)?;
                let first_group = self.read_group(None, None)?;
                let string = first_group
                    .first()
                    .and_then(TsValue::as_string)
                    .ok_or("Attributed string without a string")?
                    .to_owned();
                let total_utf16 = string.encode_utf16().count();
                let mut runs = Vec::new();
                let mut shared_attrs: BTreeMap<i64, BTreeMap<String, TsValue>> = BTreeMap::new();
                let mut cursor_utf16 = 0usize;
                while cursor_utf16 < total_utf16 {
                    let pair = self.read_group(None, None)?;
                    if pair.len() < 2 {
                        return Err("Invalid attribute run");
                    }
                    let ref_id = pair[0].as_i64().unwrap_or(0);
                    let run_len = pair[1].as_i64().ok_or("Invalid attribute run length")?;
                    if run_len <= 0 {
                        return Err("Invalid attribute run length");
                    }
                    if let std::collections::btree_map::Entry::Vacant(e) =
                        shared_attrs.entry(ref_id)
                    {
                        let attrs = self.read_attributes_dict()?;
                        e.insert(attrs);
                    }
                    let attrs = shared_attrs.get(&ref_id).cloned().unwrap_or_default();
                    let step = run_len as usize;
                    runs.push(AttrRunRaw {
                        start_utf16: cursor_utf16,
                        len_utf16: step,
                        attributes: attrs,
                    });
                    cursor_utf16 = cursor_utf16.saturating_add(step);
                }
                self.expect_end()?;
                Ok(TsValue::AttributedString { string, runs })
            }
            "NSDictionary" | "NSMutableDictionary" => {
                require_version(0)?;
                let count = self
                    .read_only("i")?
                    .as_i64()
                    .ok_or("Invalid dictionary count")?;
                if !(0..=100_000).contains(&count) {
                    return Err("Invalid dictionary count");
                }
                let mut entries = Vec::with_capacity((count as usize).min(256));
                for _ in 0..count {
                    let k = self.read_only("@")?;
                    let v = self.read_only("@")?;
                    entries.push((k, v));
                }
                self.expect_end()?;
                Ok(TsValue::Dict(entries))
            }
            "NSValue" | "NSNumber" => {
                require_version(0)?;
                let enc = match self.read_only("*")? {
                    TsValue::Str(s) => s,
                    _ => return Err("Value without encoding"),
                };
                let val = self.read_only(&enc)?;
                self.expect_end()?;
                Ok(val)
            }
            "NSData" | "NSMutableData" => {
                require_version(0)?;
                let len = self.read_only("i")?.as_i64().ok_or("Invalid data length")?;
                if len < 0 {
                    return Err("Negative data length");
                }
                let arr_enc = format!("[{len}c]");
                let bytes = match self.read_only(&arr_enc)? {
                    TsValue::Bytes(b) => b,
                    _ => return Err("Invalid NSData payload"),
                };
                self.expect_end()?;
                Ok(TsValue::Bytes(bytes))
            }
            "NSArray" | "NSMutableArray" | "NSSet" | "NSMutableSet" => {
                require_version(0)?;
                let count_enc = if cls.name.ends_with("Set") { "I" } else { "i" };
                let count = self
                    .read_only(count_enc)?
                    .as_i64()
                    .ok_or("Invalid collection count")?;
                if !(0..=100_000).contains(&count) {
                    return Err("Invalid collection count");
                }
                let mut elems = Vec::with_capacity((count as usize).min(256));
                for _ in 0..count {
                    elems.push(self.read_only("@")?);
                }
                self.expect_end()?;
                Ok(TsValue::List(elems))
            }
            "NSDate" => {
                require_version(0)?;
                let _ = self.read_only("d")?;
                self.expect_end()?;
                Ok(TsValue::Opaque(cls.name.clone()))
            }
            "NSObject" => {
                require_version(0)?;
                self.expect_end()?;
                Ok(TsValue::Opaque(cls.name.clone()))
            }
            _ => {
                loop {
                    let h = self.head(None)?;
                    if h == TAG_END_OF_OBJECT {
                        break;
                    }
                    let _ = self.read_group(Some(h), None)?;
                }
                Ok(TsValue::Opaque(cls.name.clone()))
            }
        }
    }

    fn read_attributes_dict(&mut self) -> Result<BTreeMap<String, TsValue>, &'static str> {
        let group = self.read_group(None, None)?;
        let Some(TsValue::Dict(entries)) = group.into_iter().next() else {
            return Err("Attributes are not a dictionary");
        };
        let mut map = BTreeMap::new();
        for (k, v) in entries {
            if let Some(name) = k.as_string() {
                map.insert(name.to_owned(), v);
            }
        }
        Ok(map)
    }
}

fn slice_utf16(s: &str, start_u16: usize, len_u16: usize) -> String {
    let units: Vec<u16> = s
        .encode_utf16()
        .skip(start_u16)
        .take(len_u16)
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_typedstream(bytes: &[u8]) -> Result<MessageBody, &'static str> {
    let mut reader = TypedStreamReader::new(bytes)?;
    let mut groups = Vec::new();
    while !reader.done() {
        groups.push(reader.read_group(None, None)?);
    }
    if groups.len() != 1 || groups[0].len() != 1 {
        return Err("Archive must hold exactly one root value");
    }
    match &groups[0][0] {
        TsValue::AttributedString { string, runs } => {
            let out_runs = runs
                .iter()
                .map(|r| {
                    let mention = r
                        .attributes
                        .get("__kIMMentionConfirmedMention")
                        .and_then(TsValue::as_string)
                        .map(str::to_owned);
                    let part = r
                        .attributes
                        .get("__kIMMessagePartAttributeName")
                        .and_then(TsValue::as_i64);
                    MessageRun {
                        text: strip_placeholders(&slice_utf16(string, r.start_utf16, r.len_utf16)),
                        mention,
                        part,
                    }
                })
                .collect();
            Ok(MessageBody {
                text: strip_placeholders(string),
                runs: out_runs,
                fallback: false,
            })
        }
        TsValue::Str(s) => Ok(MessageBody {
            text: strip_placeholders(s),
            runs: Vec::new(),
            fallback: false,
        }),
        _ => Ok(MessageBody {
            text: String::new(),
            runs: Vec::new(),
            fallback: false,
        }),
    }
}

// =============================================================================
// Pure Rust Binary Plist (`bplist00`) Keyed Archive String Extractor
// =============================================================================

#[derive(Debug, Clone)]
enum BplistVal {
    Str(String),
    Uid(usize),
    Array(Vec<BplistVal>),
    Dict(BTreeMap<String, BplistVal>),
    Other,
}

fn read_be_uint(bytes: &[u8]) -> usize {
    let mut acc = 0usize;
    for &b in bytes {
        acc = (acc << 8) | (b as usize);
    }
    acc
}

fn decode_bplist_object(
    data: &[u8],
    offsets: &[usize],
    obj_ref_size: usize,
    idx: usize,
    depth: usize,
) -> Option<BplistVal> {
    if depth > 64 || idx >= offsets.len() {
        return None;
    }
    let off = offsets[idx];
    if off >= data.len() {
        return None;
    }
    let marker = data[off];
    let kind = marker >> 4;
    let info = (marker & 0x0F) as usize;

    let read_count = |pos: usize, low: usize| -> Option<(usize, usize)> {
        if low < 0x0F {
            return Some((low, pos));
        }
        let int_marker = *data.get(pos)?;
        if (int_marker >> 4) != 0x1 {
            return None;
        }
        let byte_len = 1usize << (int_marker & 0x0F);
        let start = pos + 1;
        let end = start.checked_add(byte_len)?;
        let slice = data.get(start..end)?;
        Some((read_be_uint(slice), end))
    };

    match kind {
        0x5 => {
            // ASCII string
            let (len, start) = read_count(off + 1, info)?;
            let slice = data.get(start..start.checked_add(len)?)?;
            Some(BplistVal::Str(String::from_utf8_lossy(slice).into_owned()))
        }
        0x6 => {
            // UTF-16BE string
            let (chars, start) = read_count(off + 1, info)?;
            let byte_len = chars.checked_mul(2)?;
            let slice = data.get(start..start.checked_add(byte_len)?)?;
            let units: Vec<u16> = slice
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            Some(BplistVal::Str(String::from_utf16_lossy(&units)))
        }
        0x8 => {
            // UID (CF$UID)
            let byte_len = info + 1;
            let slice = data.get(off + 1..off + 1 + byte_len)?;
            Some(BplistVal::Uid(read_be_uint(slice)))
        }
        0xA => {
            // Array
            let (count, start) = read_count(off + 1, info)?;
            if count > 100_000 {
                return None;
            }
            let mut items = Vec::with_capacity(count.min(256));
            for i in 0..count {
                let ref_off = start.checked_add(i.checked_mul(obj_ref_size)?)?;
                let child_idx = read_be_uint(data.get(ref_off..ref_off + obj_ref_size)?);
                items.push(decode_bplist_object(
                    data,
                    offsets,
                    obj_ref_size,
                    child_idx,
                    depth + 1,
                )?);
            }
            Some(BplistVal::Array(items))
        }
        0xD => {
            // Dictionary
            let (count, start) = read_count(off + 1, info)?;
            if count > 100_000 {
                return None;
            }
            let vals_start = start.checked_add(count.checked_mul(obj_ref_size)?)?;
            let mut map = BTreeMap::new();
            for i in 0..count {
                let k_off = start.checked_add(i.checked_mul(obj_ref_size)?)?;
                let v_off = vals_start.checked_add(i.checked_mul(obj_ref_size)?)?;
                let k_idx = read_be_uint(data.get(k_off..k_off + obj_ref_size)?);
                let v_idx = read_be_uint(data.get(v_off..v_off + obj_ref_size)?);
                let key = decode_bplist_object(data, offsets, obj_ref_size, k_idx, depth + 1)?;
                let val = decode_bplist_object(data, offsets, obj_ref_size, v_idx, depth + 1)?;
                if let BplistVal::Str(k) = key {
                    map.insert(k, val);
                }
            }
            Some(BplistVal::Dict(map))
        }
        _ => Some(BplistVal::Other),
    }
}

fn decode_keyed_archive(bytes: &[u8]) -> Option<MessageBody> {
    if bytes.len() < 40 || !bytes.starts_with(b"bplist00") {
        return None;
    }
    let trailer = &bytes[bytes.len() - 32..];
    let offset_int_size = trailer[6] as usize;
    let obj_ref_size = trailer[7] as usize;
    if !(1..=8).contains(&offset_int_size) || !(1..=8).contains(&obj_ref_size) {
        return None;
    }
    let num_objects = read_be_uint(&trailer[8..16]);
    let top_object = read_be_uint(&trailer[16..24]);
    let offset_table_offset = read_be_uint(&trailer[24..32]);
    if num_objects == 0 || num_objects > 100_000 || top_object >= num_objects {
        return None;
    }
    let table_len = num_objects.checked_mul(offset_int_size)?;
    let table_end = offset_table_offset.checked_add(table_len)?;
    if table_end > bytes.len() - 32 {
        return None;
    }
    let mut offsets = Vec::with_capacity(num_objects);
    for i in 0..num_objects {
        let s = offset_table_offset + i * offset_int_size;
        offsets.push(read_be_uint(&bytes[s..s + offset_int_size]));
    }
    let root_dict = match decode_bplist_object(bytes, &offsets, obj_ref_size, top_object, 0)? {
        BplistVal::Dict(d) => d,
        _ => return None,
    };
    let objects = match root_dict.get("$objects")? {
        BplistVal::Array(arr) => arr,
        _ => return None,
    };
    let top_map = match root_dict.get("$top")? {
        BplistVal::Dict(d) => d,
        _ => return None,
    };
    fn resolve_bplist<'a>(v: &'a BplistVal, objects: &'a [BplistVal]) -> Option<&'a BplistVal> {
        match v {
            BplistVal::Uid(u) => objects.get(*u),
            other => Some(other),
        }
    }
    let mut cur = resolve_bplist(top_map.get("root")?, objects)?;
    for _ in 0..8 {
        match cur {
            BplistVal::Str(s) => {
                let text = strip_placeholders(s);
                let runs = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![MessageRun {
                        text: text.clone(),
                        mention: None,
                        part: None,
                    }]
                };
                return Some(MessageBody {
                    text,
                    runs,
                    fallback: true,
                });
            }
            BplistVal::Dict(d) => {
                let next = d
                    .get("NS.string")
                    .or_else(|| d.get("NSString"))
                    .or_else(|| d.get("NSAttributedString"))?;
                cur = resolve_bplist(next, objects)?;
            }
            _ => break,
        }
    }
    None
}

// =============================================================================
// Byte-Scan Fallback & Top-Level Entry Point
// =============================================================================

fn find_byte_pair(bytes: &[u8], first: u8, second: u8, from: usize) -> Option<usize> {
    if bytes.len() < 2 || from >= bytes.len() - 1 {
        return None;
    }
    (from..bytes.len() - 1).find(|&i| bytes[i] == first && bytes[i + 1] == second)
}

fn scan_archived_text(bytes: &[u8]) -> MessageBody {
    let mut text = String::new();
    if let Some(marker) = find_byte_pair(bytes, 0x01, 0x2B, 0) {
        let start = marker + 2;
        let end = find_byte_pair(bytes, 0x86, 0x84, start).unwrap_or(bytes.len());
        let raw = String::from_utf8_lossy(&bytes[start..end]);
        let trimmed = if let Some(first) = raw.chars().next()
            && (first as u32) < 32
        {
            &raw[first.len_utf8()..]
        } else {
            &raw
        };
        text = strip_placeholders(trimmed);
    }
    let runs = if text.is_empty() {
        Vec::new()
    } else {
        vec![MessageRun {
            text: text.clone(),
            mention: None,
            part: None,
        }]
    };
    MessageBody {
        text,
        runs,
        fallback: true,
    }
}

/// Decode a message body from `attributedBody` hex when present, else fall back to plain `text`.
pub fn message_body(text: Option<&str>, body_hex: Option<&str>) -> MessageBody {
    if let Some(hex_str) = body_hex
        && !hex_str.is_empty()
        && hex_str.len() <= MAX_ATTRIBUTED_BODY_HEX_LEN
        && hex_str.len().is_multiple_of(2)
        && let Ok(bytes) = hex::decode(hex_str)
    {
        if bytes.starts_with(b"bplist00") {
            if let Some(keyed) = decode_keyed_archive(&bytes) {
                return keyed;
            }
            return scan_archived_text(&bytes);
        }
        return match decode_typedstream(&bytes) {
            Ok(decoded) => decoded,
            Err(_) => scan_archived_text(&bytes),
        };
    }

    let plain = text.unwrap_or("").to_owned();
    let runs = if plain.is_empty() {
        Vec::new()
    } else {
        vec![MessageRun {
            text: plain.clone(),
            mention: None,
            part: None,
        }]
    };
    MessageBody {
        text: plain,
        runs,
        fallback: false,
    }
}

// =============================================================================
// Apple Cocoa Epoch Timestamps & Attachment Metadata
// =============================================================================

/// Convert a macOS Messages date value (nanoseconds since 2001-01-01, or legacy seconds) to Unix ms.
pub fn message_ms(value: Option<&Value>) -> Option<i64> {
    let val = value?;
    let raw: i128 = match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i as i128
            } else {
                n.as_f64()? as i128
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<i128>().ok()?
        }
        _ => return None,
    };
    if raw == 0 {
        return None;
    }
    let delta_ms = if raw > 1_000_000_000_000 {
        raw / 1_000_000
    } else {
        raw * 1000
    };
    Some((APPLE_EPOCH_MS as i128 + delta_ms) as i64)
}

/// Convert a macOS Messages date column to ISO-8601 UTC millisecond timestamp (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn message_date(value: Option<&Value>) -> Option<String> {
    let ms = message_ms(value)?;
    let dt = DateTime::<Utc>::from_timestamp_millis(ms)?;
    Some(dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// SQLite expression computing the exact same Unix-millisecond key as [`message_ms`].
pub fn message_ms_sql(column: &str) -> String {
    format!(
        "COALESCE({APPLE_EPOCH_MS}+CASE WHEN {column}>1000000000000 THEN {column}/1000000 WHEN {column}<>0 THEN {column}*1000 END,0)"
    )
}

/// Parse an ISO-8601 timestamp carrying an explicit timezone offset (`Z` or `±HH:MM` / `±HHMM`).
pub fn iso_ms(value: Option<&Value>, field_name: &str) -> Result<i64, CoreError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(CoreError::validation(
            "invalid_timestamp",
            format!("{field_name} must be an ISO-8601 timestamp with an offset"),
        ));
    };
    let trimmed = s.trim();
    let has_offset = trimmed.ends_with('Z')
        || trimmed.ends_with('z')
        || (trimmed.len() >= 6
            && matches!(trimmed.as_bytes()[trimmed.len() - 6], b'+' | b'-')
            && trimmed.as_bytes()[trimmed.len() - 3] == b':')
        || (trimmed.len() >= 5 && matches!(trimmed.as_bytes()[trimmed.len() - 5], b'+' | b'-'));
    if !has_offset {
        return Err(CoreError::validation(
            "invalid_timestamp",
            format!("{field_name} must be an ISO-8601 timestamp with an offset"),
        ));
    }
    let dt = DateTime::parse_from_rfc3339(trimmed).map_err(|_| {
        CoreError::validation(
            "invalid_timestamp",
            format!("{field_name} must be an ISO-8601 timestamp with an offset"),
        )
    })?;
    Ok(dt.timestamp_millis())
}

/// Map a raw attachment JSON object from SQLite into the wire schema (basename only for `filename`).
pub fn wire_attachment(row: &Value) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "id".to_owned(),
        json!(row.get("id").and_then(Value::as_i64).unwrap_or(0)),
    );
    if let Some(guid) = row.get("guid").and_then(Value::as_str) {
        map.insert("guid".to_owned(), json!(guid));
    }
    if let Some(filename) = row.get("filename").and_then(Value::as_str)
        && !filename.is_empty()
    {
        let base = Path::new(filename)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(filename);
        map.insert("filename".to_owned(), json!(base));
    }
    if let Some(tn) = row.get("transferName").and_then(Value::as_str)
        && !tn.is_empty()
    {
        map.insert("transferName".to_owned(), json!(tn));
    }
    if let Some(mime) = row.get("mime").and_then(Value::as_str)
        && !mime.is_empty()
    {
        map.insert("mime".to_owned(), json!(mime));
    }
    if let Some(uti) = row.get("uti").and_then(Value::as_str)
        && !uti.is_empty()
    {
        map.insert("uti".to_owned(), json!(uti));
    }
    if let Some(total) = row.get("totalBytes").and_then(Value::as_i64) {
        map.insert("totalBytes".to_owned(), json!(total));
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid `streamtyped` v4 `NSAttributedString` archive with an optional mention.
    fn build_sample_typedstream(text: &str, mention: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        // Header: version 4, len 11, "streamtyped", system version 0x81, 0xE8, 0x03 (= 1000)
        out.push(0x04);
        out.push(0x0B);
        out.extend_from_slice(b"streamtyped");
        out.push(0x81);
        out.extend_from_slice(&1000u16.to_le_bytes());

        // Root group: "@" (new shared string)
        out.push(TAG_NEW as u8);
        out.push(1);
        out.push(b'@');
        // Object: NSAttributedString (version 0) -> superclass NSObject (version 0) -> nil
        out.push(TAG_NEW as u8); // new object
        out.push(TAG_NEW as u8); // new class NSAttributedString
        out.push(TAG_NEW as u8); // new shared string
        out.push(18);
        out.extend_from_slice(b"NSAttributedString");
        out.push(0); // version 0
        out.push(TAG_NEW as u8); // superclass NSObject
        out.push(TAG_NEW as u8);
        out.push(8);
        out.extend_from_slice(b"NSObject");
        out.push(0);
        out.push(TAG_NIL as u8); // end of superclass chain

        // Group 1 inside NSAttributedString: "@" (NSString object)
        out.push(REFERENCE_BASE as u8); // ref 0 -> "@"
        out.push(TAG_NEW as u8); // new object
        out.push(TAG_NEW as u8); // new class NSString
        out.push(TAG_NEW as u8);
        out.push(8);
        out.extend_from_slice(b"NSString");
        out.push(1); // version 1
        out.push((REFERENCE_BASE + 2) as u8); // superclass NSObject (object index 2)
        // NSString payload: "+"
        out.push(TAG_NEW as u8);
        out.push(1);
        out.push(b'+');
        let bytes = text.as_bytes();
        if bytes.len() < 128 {
            out.push(bytes.len() as u8);
        } else {
            out.push(TAG_INTEGER_2 as u8);
            out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        }
        out.extend_from_slice(bytes);
        out.push(TAG_END_OF_OBJECT as u8); // end NSString

        // Run descriptor: group "iI" with ref=1, length=utf16_len
        let utf16_len = text.encode_utf16().count();
        out.push(TAG_NEW as u8);
        out.push(2);
        out.extend_from_slice(b"iI");
        out.push(1); // attr ref id
        out.push(utf16_len as u8);

        // Attributes dictionary group: "@" (ref 0)
        out.push(REFERENCE_BASE as u8);
        out.push(TAG_NEW as u8); // new dict object
        out.push(TAG_NEW as u8); // new class NSDictionary
        out.push(TAG_NEW as u8);
        out.push(12);
        out.extend_from_slice(b"NSDictionary");
        out.push(0);
        out.push((REFERENCE_BASE + 2) as u8); // NSObject (object index 2)

        // Dict count group "i"
        out.push(TAG_NEW as u8);
        out.push(1);
        out.push(b'i');
        let entry_count = if mention.is_some() { 2u8 } else { 1u8 };
        out.push(entry_count);

        // Helper to push an NSString object using existing class ref (NSString is object index 4)
        let push_nsstring = |buf: &mut Vec<u8>, s: &str| {
            buf.push(REFERENCE_BASE as u8); // "@"
            buf.push(TAG_NEW as u8); // new object
            buf.push((REFERENCE_BASE + 4) as u8); // NSString class
            buf.push((REFERENCE_BASE + 4) as u8); // "+" shared string index 4
            buf.push(s.len() as u8);
            buf.extend_from_slice(s.as_bytes());
            buf.push(TAG_END_OF_OBJECT as u8);
        };

        // Entry 1: __kIMMessagePartAttributeName -> NSNumber(0)
        push_nsstring(&mut out, "__kIMMessagePartAttributeName");
        out.push(REFERENCE_BASE as u8); // "@"
        out.push(TAG_NEW as u8); // new NSNumber
        out.push(TAG_NEW as u8); // new class NSNumber
        out.push(TAG_NEW as u8);
        out.push(8);
        out.extend_from_slice(b"NSNumber");
        out.push(0);
        out.push((REFERENCE_BASE + 2) as u8); // NSObject (object index 2)
        // NSNumber encoding "*" -> "q"
        out.push(TAG_NEW as u8);
        out.push(1);
        out.push(b'*');
        out.push(TAG_NEW as u8);
        out.push(TAG_NEW as u8);
        out.push(1);
        out.push(b'q');
        // NSNumber value group "q" -> 0
        out.push((REFERENCE_BASE + 10) as u8); // shared string "q" (index 10)
        out.push(0);
        out.push(TAG_END_OF_OBJECT as u8);

        if let Some(handle) = mention {
            push_nsstring(&mut out, "__kIMMentionConfirmedMention");
            push_nsstring(&mut out, handle);
        }

        out.push(TAG_END_OF_OBJECT as u8); // end NSDictionary
        out.push(TAG_END_OF_OBJECT as u8); // end NSAttributedString
        out
    }

    #[test]
    fn decodes_typedstream_attributed_body_with_mentions_and_strips_placeholder() {
        let blob = build_sample_typedstream("Hi \u{FFFC}@Alex!", Some("+15555550100"));
        let decoded = message_body(None, Some(&hex::encode(&blob)));
        assert!(!decoded.fallback);
        assert_eq!(decoded.text, "Hi @Alex!");
        assert_eq!(decoded.runs.len(), 1);
        assert_eq!(decoded.runs[0].text, "Hi @Alex!");
        assert_eq!(decoded.runs[0].mention.as_deref(), Some("+15555550100"));
        assert_eq!(decoded.runs[0].part, Some(0));
    }

    #[test]
    fn falls_back_cleanly_on_truncated_typedstream_using_byte_scan() {
        let mut raw = vec![0x04, 0x0B];
        raw.extend_from_slice(b"streamtyped");
        raw.extend_from_slice(&[0x00, 0x01, 0x2B, 0x05]);
        raw.extend_from_slice(b"Hello");
        raw.extend_from_slice(&[0x86, 0x84, 0x00]);
        let decoded = message_body(Some("ignored"), Some(&hex::encode(&raw)));
        assert!(decoded.fallback);
        assert_eq!(decoded.text, "Hello");
    }

    #[test]
    fn handles_apple_epoch_nanoseconds_and_legacy_seconds() {
        // 2024-01-01T00:00:00.000Z is 725760000 seconds after 2001-01-01
        let sec = 725_760_000i64;
        let ns = sec * 1_000_000_000;
        assert_eq!(
            message_date(Some(&json!(ns))).as_deref(),
            Some("2024-01-01T00:00:00.000Z")
        );
        assert_eq!(
            message_date(Some(&json!(sec))).as_deref(),
            Some("2024-01-01T00:00:00.000Z")
        );
        assert_eq!(message_date(Some(&json!(0))), None);
    }

    #[test]
    fn iso_ms_requires_explicit_timezone_offset() {
        assert!(iso_ms(Some(&json!("2026-12-25T10:00:00Z")), "since").is_ok());
        assert!(iso_ms(Some(&json!("2026-12-25T10:00:00+08:00")), "since").is_ok());
        assert!(iso_ms(Some(&json!("2026-12-25T10:00:00")), "since").is_err());
    }
}
