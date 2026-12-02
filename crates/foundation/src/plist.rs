//! Property-list parsing and writing for
//! NSPropertyListSerialization and NSString's propertyList
//! methods: XML plists, binary plists (bplist00), and the
//! old-style OpenStep format used by .strings files.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum PlistValue {
    Dict(Vec<(String, PlistValue)>),
    Array(Vec<PlistValue>),
    String(String),
    Int(i64),
    UInt(u64),
    Real(f64),
    Bool(bool),
    Data(Vec<u8>),
    /// Seconds since 2001-01-01 (the plist date epoch).
    Date(f64),
    Uid(u64),
}

impl PlistValue {
    pub fn as_dict(&self) -> Option<&Vec<(String, PlistValue)>> {
        match self {
            Self::Dict(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn dict_get(&self, key: &str) -> Option<&PlistValue> {
        self.as_dict()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlistError {
    pub message: String,
}

impl fmt::Display for PlistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for PlistError {}

fn err(message: impl Into<String>) -> PlistError {
    PlistError {
        message: message.into(),
    }
}

/// Which plist format a byte stream holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlistFormat {
    Xml,
    Binary,
    OpenStep,
}

pub fn detect_format(bytes: &[u8]) -> PlistFormat {
    if bytes.starts_with(b"bplist00") {
        return PlistFormat::Binary;
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('<') {
        PlistFormat::Xml
    } else {
        PlistFormat::OpenStep
    }
}

pub fn parse(bytes: &[u8]) -> Result<(PlistValue, PlistFormat), PlistError> {
    match detect_format(bytes) {
        PlistFormat::Binary => Ok((parse_binary(bytes)?, PlistFormat::Binary)),
        PlistFormat::Xml => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            Ok((parse_xml(&text)?, PlistFormat::Xml))
        }
        PlistFormat::OpenStep => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            Ok((parse_openstep(&text)?, PlistFormat::OpenStep))
        }
    }
}

// ---------------------------------------------------------------------------
// XML plists

struct XmlParser<'a> {
    chars: Vec<char>,
    pos: usize,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl XmlParser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn starts_with(&self, s: &str) -> bool {
        let tail: String = self.chars[self.pos..].iter().take(s.chars().count()).collect();
        tail == s
    }

    fn skip_misc(&mut self) {
        loop {
            while matches!(self.peek(), Some(c) if c.is_whitespace()) {
                self.pos += 1;
            }
            if self.starts_with("<!--") {
                self.skip_until("-->");
            } else if self.starts_with("<?") {
                self.skip_until("?>");
            } else if self.starts_with("<!DOCTYPE") {
                self.skip_until(">");
            } else {
                break;
            }
        }
    }

    fn skip_until(&mut self, end: &str) {
        while self.pos < self.chars.len() && !self.starts_with(end) {
            self.pos += 1;
        }
        self.pos += end.chars().count();
    }

    /// Read a tag: returns (name, is_close, is_self_close).
    fn read_tag(&mut self) -> Result<(String, bool, bool), PlistError> {
        self.skip_misc();
        if self.peek() != Some('<') {
            return Err(err("expected '<' in XML plist"));
        }
        self.pos += 1;
        let close = if self.peek() == Some('/') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                name.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        // Skip attributes up to '>' or '/>'.
        let mut self_close = false;
        loop {
            match self.peek() {
                Some('>') => {
                    self.pos += 1;
                    break;
                }
                Some('/') => {
                    self.pos += 1;
                    if self.peek() == Some('>') {
                        self.pos += 1;
                        self_close = true;
                        break;
                    }
                }
                Some('"') => {
                    self.pos += 1;
                    while matches!(self.peek(), Some(c) if c != '"') {
                        self.pos += 1;
                    }
                    self.pos += 1;
                }
                Some(_) => {
                    self.pos += 1;
                }
                None => return Err(err("unterminated tag")),
            }
        }
        Ok((name, close, self_close))
    }

    /// Read text content up to the next '<', decoding entities.
    fn read_text(&mut self) -> String {
        let mut out = String::new();
        loop {
            match self.peek() {
                None | Some('<') => break,
                Some('&') => {
                    self.pos += 1;
                    let mut entity = String::new();
                    while matches!(self.peek(), Some(c) if c != ';' && c != '<') {
                        entity.push(self.peek().unwrap());
                        self.pos += 1;
                    }
                    if self.peek() == Some(';') {
                        self.pos += 1;
                    }
                    match entity.as_str() {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        _ => {
                            if let Some(hex) = entity.strip_prefix("#x") {
                                if let Ok(n) = u32::from_str_radix(hex, 16) {
                                    if let Some(c) = char::from_u32(n) {
                                        out.push(c);
                                        continue;
                                    }
                                }
                            }
                            if let Some(dec) = entity.strip_prefix('#') {
                                if let Ok(n) = dec.parse::<u32>() {
                                    if let Some(c) = char::from_u32(n) {
                                        out.push(c);
                                        continue;
                                    }
                                }
                            }
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                }
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
        out
    }

    fn parse_value(&mut self) -> Result<PlistValue, PlistError> {
        let (name, close, self_close) = self.read_tag()?;
        if close {
            return Err(err(format!("unexpected closing tag </{name}>")));
        }
        match name.as_str() {
            "plist" => {
                let value = self.parse_value()?;
                let (end, close, _) = self.read_tag()?;
                if end != "plist" || !close {
                    return Err(err("expected </plist>"));
                }
                Ok(value)
            }
            "dict" => {
                if self_close {
                    return Ok(PlistValue::Dict(Vec::new()));
                }
                let mut entries = Vec::new();
                loop {
                    self.skip_misc();
                    if self.starts_with("</dict") {
                        self.read_tag()?;
                        return Ok(PlistValue::Dict(entries));
                    }
                    let (key_tag, _, _) = self.read_tag()?;
                    if key_tag != "key" {
                        return Err(err("expected <key> in dict"));
                    }
                    let key = self.read_text();
                    let (end, close, _) = self.read_tag()?;
                    if end != "key" || !close {
                        return Err(err("expected </key>"));
                    }
                    let value = self.parse_value()?;
                    entries.push((key, value));
                }
            }
            "array" => {
                if self_close {
                    return Ok(PlistValue::Array(Vec::new()));
                }
                let mut items = Vec::new();
                loop {
                    self.skip_misc();
                    if self.starts_with("</array") {
                        self.read_tag()?;
                        return Ok(PlistValue::Array(items));
                    }
                    items.push(self.parse_value()?);
                }
            }
            "string" => {
                if self_close {
                    return Ok(PlistValue::String(String::new()));
                }
                let text = self.read_text();
                self.expect_close("string")?;
                Ok(PlistValue::String(text))
            }
            "integer" => {
                let text = self.read_text();
                self.expect_close("integer")?;
                let text = text.trim();
                if let Ok(v) = text.parse::<i64>() {
                    Ok(PlistValue::Int(v))
                } else if let Ok(v) = text.parse::<u64>() {
                    Ok(PlistValue::UInt(v))
                } else {
                    Err(err(format!("bad integer '{text}'")))
                }
            }
            "real" => {
                let text = self.read_text();
                self.expect_close("real")?;
                let text = text.trim();
                match text {
                    "nan" => Ok(PlistValue::Real(f64::NAN)),
                    "+infinity" | "infinity" => Ok(PlistValue::Real(f64::INFINITY)),
                    "-infinity" => Ok(PlistValue::Real(f64::NEG_INFINITY)),
                    _ => text
                        .parse::<f64>()
                        .map(PlistValue::Real)
                        .map_err(|_| err(format!("bad real '{text}'"))),
                }
            }
            "true" => Ok(PlistValue::Bool(true)),
            "false" => Ok(PlistValue::Bool(false)),
            "data" => {
                let text = self.read_text();
                self.expect_close("data")?;
                let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                Ok(PlistValue::Data(base64_decode(&cleaned)?))
            }
            "date" => {
                let text = self.read_text();
                self.expect_close("date")?;
                Ok(PlistValue::Date(parse_iso8601(text.trim())?))
            }
            other => Err(err(format!("unknown plist element <{other}>"))),
        }
    }

    fn expect_close(&mut self, name: &str) -> Result<(), PlistError> {
        let (end, close, _) = self.read_tag()?;
        if end == name && close {
            Ok(())
        } else {
            Err(err(format!("expected </{name}>")))
        }
    }
}

pub fn parse_xml(text: &str) -> Result<PlistValue, PlistError> {
    let mut parser = XmlParser {
        chars: text.chars().collect(),
        pos: 0,
        _marker: std::marker::PhantomData,
    };
    parser.parse_value()
}

/// Serialize in the old-style OpenStep format.
pub fn write_openstep(value: &PlistValue) -> String {
    let mut out = String::new();
    write_openstep_value(&mut out, value, 0);
    out.push('\n');
    out
}

fn write_openstep_value(out: &mut String, value: &PlistValue, depth: usize) {
    let indent = "\t".repeat(depth);
    let inner = "\t".repeat(depth + 1);
    match value {
        PlistValue::Dict(members) => {
            out.push_str("{\n");
            for (key, member) in members {
                out.push_str(&inner);
                out.push_str(&openstep_string(key));
                out.push_str(" = ");
                write_openstep_value(out, member, depth + 1);
                out.push_str(";\n");
            }
            out.push_str(&indent);
            out.push('}');
        }
        PlistValue::Array(items) => {
            out.push_str("(\n");
            for item in items {
                out.push_str(&inner);
                write_openstep_value(out, item, depth + 1);
                out.push_str(",\n");
            }
            out.push_str(&indent);
            out.push(')');
        }
        PlistValue::String(s) => out.push_str(&openstep_string(s)),
        PlistValue::Int(v) => out.push_str(&v.to_string()),
        PlistValue::UInt(v) => out.push_str(&v.to_string()),
        PlistValue::Real(v) => out.push_str(&format!("{v}")),
        PlistValue::Bool(b) => out.push_str(if *b { "1" } else { "0" }),
        PlistValue::Data(bytes) => {
            out.push('<');
            for (i, byte) in bytes.iter().enumerate() {
                if i > 0 && i % 4 == 0 {
                    out.push(' ');
                }
                out.push_str(&format!("{byte:02x}"));
            }
            out.push('>');
        }
        PlistValue::Date(seconds) => {
            // OpenStep has no date type; write the reference
            // interval as a string, as old writers did.
            out.push_str(&openstep_string(&format!("{seconds}")));
        }
        PlistValue::Uid(uid) => out.push_str(&uid.to_string()),
    }
}

fn openstep_string(s: &str) -> String {
    let bare = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '/' | ':' | '.' | '-'));
    if bare {
        return s.to_string();
    }
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\U{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Serialize as an XML plist (version 1.0).
pub fn write_xml(value: &PlistValue) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    );
    out.push_str("<plist version=\"1.0\">\n");
    write_xml_value(&mut out, value, 0);
    out.push_str("</plist>\n");
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn write_xml_value(out: &mut String, value: &PlistValue, depth: usize) {
    let indent = "\t".repeat(depth);
    match value {
        PlistValue::Dict(entries) => {
            if entries.is_empty() {
                out.push_str(&format!("{indent}<dict/>\n"));
                return;
            }
            out.push_str(&format!("{indent}<dict>\n"));
            for (key, member) in entries {
                out.push_str(&format!("{indent}\t<key>{}</key>\n", xml_escape(key)));
                write_xml_value(out, member, depth + 1);
            }
            out.push_str(&format!("{indent}</dict>\n"));
        }
        PlistValue::Array(items) => {
            if items.is_empty() {
                out.push_str(&format!("{indent}<array/>\n"));
                return;
            }
            out.push_str(&format!("{indent}<array>\n"));
            for item in items {
                write_xml_value(out, item, depth + 1);
            }
            out.push_str(&format!("{indent}</array>\n"));
        }
        PlistValue::String(s) => {
            out.push_str(&format!("{indent}<string>{}</string>\n", xml_escape(s)))
        }
        PlistValue::Int(v) => out.push_str(&format!("{indent}<integer>{v}</integer>\n")),
        PlistValue::UInt(v) => out.push_str(&format!("{indent}<integer>{v}</integer>\n")),
        PlistValue::Real(v) => {
            let text = if v.is_nan() {
                "nan".to_string()
            } else if v.is_infinite() {
                if *v > 0.0 {
                    "+infinity".to_string()
                } else {
                    "-infinity".to_string()
                }
            } else {
                format!("{v}")
            };
            out.push_str(&format!("{indent}<real>{text}</real>\n"))
        }
        PlistValue::Bool(b) => {
            out.push_str(&format!("{indent}<{}/>\n", if *b { "true" } else { "false" }))
        }
        PlistValue::Data(bytes) => {
            out.push_str(&format!("{indent}<data>\n"));
            let encoded = base64_encode(bytes);
            // Wrap at 68 columns like Apple's writer.
            let mut rest = encoded.as_str();
            while !rest.is_empty() {
                let take = rest.len().min(68);
                out.push_str(&format!("{indent}\t{}\n", &rest[..take]));
                rest = &rest[take..];
            }
            out.push_str(&format!("{indent}</data>\n"));
        }
        PlistValue::Date(seconds) => {
            out.push_str(&format!(
                "{indent}<date>{}</date>\n",
                format_iso8601(*seconds)
            ))
        }
        PlistValue::Uid(v) => {
            out.push_str(&format!(
                "{indent}<dict>\n{indent}\t<key>CF$UID</key>\n{indent}\t<integer>{v}</integer>\n{indent}</dict>\n"
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Dates (ISO 8601, plist epoch 2001-01-01T00:00:00Z)

/// Seconds from 1970-01-01 to 2001-01-01.
pub const PLIST_EPOCH_OFFSET: f64 = 978_307_200.0;

fn civil_to_days(year: i64, month: u32, day: u32) -> i64 {
    // Howard Hinnant's days-from-civil.
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((month + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn days_to_civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}

/// Parse "2001-01-01T00:00:00Z" (fractional seconds allowed)
/// into seconds since the plist epoch.
pub fn parse_iso8601(text: &str) -> Result<f64, PlistError> {
    let bad = || err(format!("bad ISO 8601 date '{text}'"));
    let (date_part, time_part) = text.split_once('T').ok_or_else(bad)?;
    let mut date_fields = date_part.split('-');
    let year: i64 = date_fields.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let month: u32 = date_fields.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let day: u32 = date_fields.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let time_part = time_part.trim_end_matches('Z');
    let mut time_fields = time_part.split(':');
    let hour: f64 = time_fields.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let minute: f64 = time_fields.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let second: f64 = time_fields.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let days = civil_to_days(year, month, day);
    let epoch_days = civil_to_days(2001, 1, 1);
    Ok((days - epoch_days) as f64 * 86400.0 + hour * 3600.0 + minute * 60.0 + second)
}

pub fn format_iso8601(seconds_since_epoch: f64) -> String {
    let total = seconds_since_epoch;
    let days = (total / 86400.0).floor() as i64;
    let mut rest = total - days as f64 * 86400.0;
    let (year, month, day) = days_to_civil(days + civil_to_days(2001, 1, 1));
    let hour = (rest / 3600.0).floor() as u32;
    rest -= hour as f64 * 3600.0;
    let minute = (rest / 60.0).floor() as u32;
    let second = rest - minute as f64 * 60.0;
    if (second.fract()).abs() < 1e-9 {
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{:02}Z",
            second as u32
        )
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:09.6}Z")
    }
}

// ---------------------------------------------------------------------------
// Base64

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64[(n >> 18) as usize & 63] as char);
        out.push(BASE64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            BASE64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, PlistError> {
    let mut values = Vec::new();
    for c in text.chars() {
        match c {
            'A'..='Z' => values.push(c as u8 - b'A'),
            'a'..='z' => values.push(c as u8 - b'a' + 26),
            '0'..='9' => values.push(c as u8 - b'0' + 52),
            '+' => values.push(62),
            '/' => values.push(63),
            '=' => break,
            c if c.is_whitespace() => {}
            _ => return Err(err(format!("bad base64 character '{c}'"))),
        }
    }
    let mut out = Vec::new();
    for chunk in values.chunks(4) {
        if chunk.len() < 2 {
            return Err(err("truncated base64"));
        }
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((*chunk.get(2).unwrap_or(&0) as u32) << 6)
            | (*chunk.get(3).unwrap_or(&0) as u32);
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Binary plists (bplist00)

struct BinaryReader<'a> {
    bytes: &'a [u8],
    offsets: Vec<u64>,
    ref_size: usize,
}

impl<'a> BinaryReader<'a> {
    fn read_be(&self, at: usize, size: usize) -> Result<u64, PlistError> {
        let slice = self
            .bytes
            .get(at..at + size)
            .ok_or_else(|| err("binary plist read out of bounds"))?;
        let mut value: u64 = 0;
        for byte in slice {
            value = (value << 8) | *byte as u64;
        }
        Ok(value)
    }

    fn object(&self, index: u64, depth: usize) -> Result<PlistValue, PlistError> {
        if depth > 512 {
            return Err(err("binary plist nesting too deep"));
        }
        let offset = *self
            .offsets
            .get(index as usize)
            .ok_or_else(|| err("binary plist reference out of bounds"))? as usize;
        let marker = *self
            .bytes
            .get(offset)
            .ok_or_else(|| err("binary plist object out of bounds"))?;
        let kind = marker >> 4;
        let info = (marker & 0x0F) as usize;
        let mut pos = offset + 1;
        let count = if info == 0x0F {
            // Extended size: an int object follows.
            let int_marker = *self
                .bytes
                .get(pos)
                .ok_or_else(|| err("binary plist size out of bounds"))?;
            if int_marker >> 4 != 0x1 {
                return Err(err("binary plist extended size is not an int"));
            }
            let size = 1usize << (int_marker & 0x0F);
            let value = self.read_be(pos + 1, size)?;
            pos += 1 + size;
            value as usize
        } else {
            info
        };
        match kind {
            0x0 => match info {
                0x0 => Ok(PlistValue::String(String::new())), // null -> empty string slot
                0x8 => Ok(PlistValue::Bool(false)),
                0x9 => Ok(PlistValue::Bool(true)),
                0xF => Ok(PlistValue::String(String::new())), // fill
                _ => Err(err("unknown binary plist simple value")),
            },
            0x1 => {
                let size = 1usize << info;
                if size > 16 {
                    return Err(err("binary plist int too large"));
                }
                if size == 16 {
                    // 128-bit int: keep the low 64 bits when the
                    // high half is a sign extension.
                    let hi = self.read_be(pos, 8)?;
                    let lo = self.read_be(pos + 8, 8)?;
                    if hi == 0 {
                        return Ok(PlistValue::UInt(lo));
                    }
                    if hi == u64::MAX {
                        return Ok(PlistValue::Int(lo as i64));
                    }
                    return Err(err("binary plist 128-bit int out of range"));
                }
                let value = self.read_be(pos, size)?;
                // Sign-extend from the stored width.
                let shift = 64 - size * 8;
                let signed = ((value << shift) as i64) >> shift;
                if signed < 0 {
                    Ok(PlistValue::Int(signed))
                } else if value > i64::MAX as u64 {
                    Ok(PlistValue::UInt(value))
                } else {
                    Ok(PlistValue::Int(signed))
                }
            }
            0x2 => {
                let size = 1usize << info;
                match size {
                    4 => {
                        let bits = self.read_be(pos, 4)? as u32;
                        Ok(PlistValue::Real(f32::from_bits(bits) as f64))
                    }
                    8 => {
                        let bits = self.read_be(pos, 8)?;
                        Ok(PlistValue::Real(f64::from_bits(bits)))
                    }
                    _ => Err(err("binary plist real has bad size")),
                }
            }
            0x3 => {
                let bits = self.read_be(pos, 8)?;
                Ok(PlistValue::Date(f64::from_bits(bits)))
            }
            0x4 => {
                let data = self
                    .bytes
                    .get(pos..pos + count)
                    .ok_or_else(|| err("binary plist data out of bounds"))?;
                Ok(PlistValue::Data(data.to_vec()))
            }
            0x5 => {
                let data = self
                    .bytes
                    .get(pos..pos + count)
                    .ok_or_else(|| err("binary plist string out of bounds"))?;
                Ok(PlistValue::String(
                    data.iter().map(|b| *b as char).collect(),
                ))
            }
            0x6 => {
                let mut units = Vec::with_capacity(count);
                for i in 0..count {
                    units.push(self.read_be(pos + i * 2, 2)? as u16);
                }
                Ok(PlistValue::String(String::from_utf16_lossy(&units)))
            }
            0x8 => {
                let size = info + 1;
                let value = self.read_be(pos, size)?;
                Ok(PlistValue::Uid(value))
            }
            0xA => {
                let mut items = Vec::with_capacity(count);
                for i in 0..count {
                    let reference = self.read_be(pos + i * self.ref_size, self.ref_size)?;
                    items.push(self.object(reference, depth + 1)?);
                }
                Ok(PlistValue::Array(items))
            }
            0xD => {
                let mut entries = Vec::with_capacity(count);
                let values_at = pos + count * self.ref_size;
                for i in 0..count {
                    let key_ref = self.read_be(pos + i * self.ref_size, self.ref_size)?;
                    let value_ref =
                        self.read_be(values_at + i * self.ref_size, self.ref_size)?;
                    let key = match self.object(key_ref, depth + 1)? {
                        PlistValue::String(s) => s,
                        _ => return Err(err("binary plist dict key is not a string")),
                    };
                    let value = self.object(value_ref, depth + 1)?;
                    entries.push((key, value));
                }
                Ok(PlistValue::Dict(entries))
            }
            _ => Err(err(format!("unknown binary plist marker {kind:#x}"))),
        }
    }
}

pub fn parse_binary(bytes: &[u8]) -> Result<PlistValue, PlistError> {
    if bytes.len() < 8 + 32 || !bytes.starts_with(b"bplist00") {
        return Err(err("not a binary plist"));
    }
    let trailer_at = bytes.len() - 32;
    let offset_size = bytes[trailer_at + 6] as usize;
    let ref_size = bytes[trailer_at + 7] as usize;
    let read_trailer = |at: usize| -> Result<u64, PlistError> {
        let slice = bytes
            .get(at..at + 8)
            .ok_or_else(|| err("binary plist trailer out of bounds"))?;
        let mut value: u64 = 0;
        for byte in slice {
            value = (value << 8) | *byte as u64;
        }
        Ok(value)
    };
    let num_objects = read_trailer(trailer_at + 8)? as usize;
    let top_object = read_trailer(trailer_at + 16)?;
    let offset_table_at = read_trailer(trailer_at + 24)? as usize;
    if offset_size == 0 || offset_size > 8 || ref_size == 0 || ref_size > 8 {
        return Err(err("binary plist has bad offset/reference sizes"));
    }
    let mut offsets = Vec::with_capacity(num_objects);
    for i in 0..num_objects {
        let at = offset_table_at + i * offset_size;
        let slice = bytes
            .get(at..at + offset_size)
            .ok_or_else(|| err("binary plist offset table out of bounds"))?;
        let mut value: u64 = 0;
        for byte in slice {
            value = (value << 8) | *byte as u64;
        }
        offsets.push(value);
    }
    let reader = BinaryReader {
        bytes,
        offsets,
        ref_size,
    };
    reader.object(top_object, 0)
}

/// Serialize as a binary plist (bplist00).
pub fn write_binary(value: &PlistValue) -> Vec<u8> {
    // Flatten into an object table; identical strings are
    // deduplicated like Apple's writer does.
    fn collect(
        value: &PlistValue,
        objects: &mut Vec<PlistValue>,
        strings: &mut std::collections::HashMap<String, usize>,
    ) -> usize {
        if let PlistValue::String(s) = value {
            if let Some(index) = strings.get(s) {
                return *index;
            }
            let index = objects.len();
            strings.insert(s.clone(), index);
            objects.push(value.clone());
            return index;
        }
        let index = objects.len();
        objects.push(PlistValue::String(String::new())); // placeholder
        let stored = match value {
            PlistValue::Array(items) => {
                let refs: Vec<PlistValue> = items
                    .iter()
                    .map(|item| PlistValue::Uid(collect(item, objects, strings) as u64))
                    .collect();
                PlistValue::Array(refs)
            }
            PlistValue::Dict(entries) => {
                let refs: Vec<(String, PlistValue)> = entries
                    .iter()
                    .map(|(key, member)| {
                        let key_ref = collect(&PlistValue::String(key.clone()), objects, strings);
                        let value_ref = collect(member, objects, strings);
                        (
                            format!("\u{1}ref{key_ref}"),
                            PlistValue::Uid(value_ref as u64),
                        )
                    })
                    .collect();
                PlistValue::Dict(refs)
            }
            other => other.clone(),
        };
        objects[index] = stored;
        index
    }

    let mut objects: Vec<PlistValue> = Vec::new();
    let mut strings = std::collections::HashMap::new();
    let top = collect(value, &mut objects, &mut strings);

    let ref_size = if objects.len() < 256 {
        1
    } else if objects.len() < 65536 {
        2
    } else {
        4
    };

    fn write_int(out: &mut Vec<u8>, value: u64, size: usize) {
        for i in (0..size).rev() {
            out.push((value >> (i * 8)) as u8);
        }
    }

    fn write_marker_count(out: &mut Vec<u8>, kind: u8, count: usize) {
        if count < 15 {
            out.push((kind << 4) | count as u8);
        } else {
            out.push((kind << 4) | 0x0F);
            // Extended count as an int object.
            if count < 256 {
                out.push(0x10);
                out.push(count as u8);
            } else if count < 65536 {
                out.push(0x11);
                write_int(out, count as u64, 2);
            } else {
                out.push(0x12);
                write_int(out, count as u64, 4);
            }
        }
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"bplist00");
    let mut offsets = Vec::with_capacity(objects.len());
    for object in &objects {
        offsets.push(out.len() as u64);
        match object {
            PlistValue::Bool(b) => out.push(if *b { 0x09 } else { 0x08 }),
            PlistValue::Int(v) => {
                if *v >= 0 && *v < 256 {
                    out.push(0x10);
                    out.push(*v as u8);
                } else if *v >= 0 && *v < 65536 {
                    out.push(0x11);
                    write_int(&mut out, *v as u64, 2);
                } else if *v >= 0 && *v < (1i64 << 32) {
                    out.push(0x12);
                    write_int(&mut out, *v as u64, 4);
                } else {
                    out.push(0x13);
                    write_int(&mut out, *v as u64, 8);
                }
            }
            PlistValue::UInt(v) => {
                if *v < (1u64 << 63) {
                    out.push(0x13);
                    write_int(&mut out, *v, 8);
                } else {
                    out.push(0x14);
                    write_int(&mut out, 0, 8);
                    write_int(&mut out, *v, 8);
                }
            }
            PlistValue::Real(v) => {
                out.push(0x23);
                write_int(&mut out, v.to_bits(), 8);
            }
            PlistValue::Date(seconds) => {
                out.push(0x33);
                write_int(&mut out, seconds.to_bits(), 8);
            }
            PlistValue::Data(bytes) => {
                write_marker_count(&mut out, 0x4, bytes.len());
                out.extend_from_slice(bytes);
            }
            PlistValue::String(s) => {
                if s.is_ascii() {
                    write_marker_count(&mut out, 0x5, s.len());
                    out.extend_from_slice(s.as_bytes());
                } else {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    write_marker_count(&mut out, 0x6, units.len());
                    for unit in units {
                        write_int(&mut out, unit as u64, 2);
                    }
                }
            }
            PlistValue::Uid(v) => {
                let size = if *v < 256 {
                    1
                } else if *v < 65536 {
                    2
                } else if *v < (1u64 << 32) {
                    4
                } else {
                    8
                };
                out.push(0x80 | (size - 1) as u8);
                write_int(&mut out, *v, size);
            }
            PlistValue::Array(refs) => {
                write_marker_count(&mut out, 0xA, refs.len());
                for reference in refs {
                    if let PlistValue::Uid(index) = reference {
                        write_int(&mut out, *index, ref_size);
                    }
                }
            }
            PlistValue::Dict(entries) => {
                write_marker_count(&mut out, 0xD, entries.len());
                for (key, _) in entries {
                    let key_ref: u64 = key
                        .strip_prefix("\u{1}ref")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    write_int(&mut out, key_ref, ref_size);
                }
                for (_, member) in entries {
                    if let PlistValue::Uid(index) = member {
                        write_int(&mut out, *index, ref_size);
                    }
                }
            }
        }
    }
    let offset_table_at = out.len() as u64;
    let max_offset = *offsets.iter().max().unwrap_or(&0);
    let offset_size = if max_offset < 256 {
        1
    } else if max_offset < 65536 {
        2
    } else if max_offset < (1u64 << 32) {
        4
    } else {
        8
    };
    for offset in &offsets {
        write_int(&mut out, *offset, offset_size);
    }
    // Trailer: 6 unused bytes, offset size, ref size, object
    // count, top object, offset table position.
    out.extend_from_slice(&[0u8; 6]);
    out.push(offset_size as u8);
    out.push(ref_size as u8);
    write_int(&mut out, objects.len() as u64, 8);
    write_int(&mut out, top as u64, 8);
    write_int(&mut out, offset_table_at, 8);
    out
}

// ---------------------------------------------------------------------------
// OpenStep (old-style) plists and .strings files

struct OpenStepParser {
    chars: Vec<char>,
    pos: usize,
}

impl OpenStepParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(c) if c.is_whitespace()) {
                self.pos += 1;
            }
            if self.peek() == Some('/') && self.chars.get(self.pos + 1) == Some(&'/') {
                while matches!(self.peek(), Some(c) if c != '\n') {
                    self.pos += 1;
                }
            } else if self.peek() == Some('/') && self.chars.get(self.pos + 1) == Some(&'*') {
                self.pos += 2;
                while self.pos + 1 < self.chars.len()
                    && !(self.chars[self.pos] == '*' && self.chars[self.pos + 1] == '/')
                {
                    self.pos += 1;
                }
                self.pos += 2;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self) -> Result<PlistValue, PlistError> {
        self.skip_ws_and_comments();
        match self.peek() {
            Some('{') => {
                self.pos += 1;
                let mut entries = Vec::new();
                loop {
                    self.skip_ws_and_comments();
                    if self.peek() == Some('}') {
                        self.pos += 1;
                        return Ok(PlistValue::Dict(entries));
                    }
                    let key = match self.parse_value()? {
                        PlistValue::String(s) => s,
                        _ => return Err(err("OpenStep dict key is not a string")),
                    };
                    self.skip_ws_and_comments();
                    if self.peek() != Some('=') {
                        return Err(err("expected '=' in OpenStep dict"));
                    }
                    self.pos += 1;
                    let value = self.parse_value()?;
                    self.skip_ws_and_comments();
                    if self.peek() == Some(';') {
                        self.pos += 1;
                    }
                    entries.push((key, value));
                }
            }
            Some('(') => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws_and_comments();
                    if self.peek() == Some(')') {
                        self.pos += 1;
                        return Ok(PlistValue::Array(items));
                    }
                    items.push(self.parse_value()?);
                    self.skip_ws_and_comments();
                    if self.peek() == Some(',') {
                        self.pos += 1;
                    }
                }
            }
            Some('<') => {
                self.pos += 1;
                let mut hex = String::new();
                while matches!(self.peek(), Some(c) if c != '>') {
                    let c = self.peek().unwrap();
                    if !c.is_whitespace() {
                        hex.push(c);
                    }
                    self.pos += 1;
                }
                self.pos += 1;
                let mut bytes = Vec::new();
                let hex_bytes = hex.as_bytes();
                if hex_bytes.len() % 2 != 0 {
                    return Err(err("odd-length OpenStep data"));
                }
                for pair in hex_bytes.chunks(2) {
                    let text = std::str::from_utf8(pair).unwrap_or("00");
                    bytes.push(
                        u8::from_str_radix(text, 16)
                            .map_err(|_| err("bad OpenStep data hex"))?,
                    );
                }
                Ok(PlistValue::Data(bytes))
            }
            Some('"') => Ok(PlistValue::String(self.parse_quoted()?)),
            Some(_) => {
                let mut word = String::new();
                while let Some(c) = self.peek() {
                    if c.is_whitespace() || matches!(c, '=' | ';' | ',' | '{' | '}' | '(' | ')' | '<' | '>') {
                        break;
                    }
                    word.push(c);
                    self.pos += 1;
                }
                if word.is_empty() {
                    return Err(err("expected OpenStep value"));
                }
                // Bare words that look like numbers stay strings
                // in the old-style format, matching NSString's
                // propertyList parsing.
                Ok(PlistValue::String(word))
            }
            None => Err(err("unexpected end of OpenStep plist")),
        }
    }

    fn parse_quoted(&mut self) -> Result<String, PlistError> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(err("unterminated OpenStep string"));
            };
            self.pos += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.peek().ok_or_else(|| err("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'U' => {
                            let mut code = 0u32;
                            for _ in 0..4 {
                                let digit = self
                                    .peek()
                                    .ok_or_else(|| err("short \\U escape"))?;
                                self.pos += 1;
                                code = code * 16
                                    + digit
                                        .to_digit(16)
                                        .ok_or_else(|| err("bad \\U escape"))?;
                            }
                            out.push(
                                char::from_u32(code).ok_or_else(|| err("bad \\U code point"))?,
                            );
                        }
                        '0'..='7' => {
                            let mut code = esc.to_digit(8).unwrap();
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(d @ '0'..='7') => {
                                        code = code * 8 + d.to_digit(8).unwrap();
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(
                                char::from_u32(code).ok_or_else(|| err("bad octal escape"))?,
                            );
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
    }
}

pub fn parse_openstep(text: &str) -> Result<PlistValue, PlistError> {
    let mut parser = OpenStepParser {
        chars: text.chars().collect(),
        pos: 0,
    };
    // A .strings file is a bare dict body: key = value; pairs
    // without braces. Detect that shape and wrap it.
    parser.skip_ws_and_comments();
    if parser.peek() != Some('{') && parser.peek() != Some('(') {
        // Try the strings-file shape first when an '=' appears
        // before any ';' at the top level.
        let mut probe = OpenStepParser {
            chars: parser.chars.clone(),
            pos: parser.pos,
        };
        if let Ok(PlistValue::String(_)) = probe.parse_value() {
            probe.skip_ws_and_comments();
            if probe.peek() == Some('=') {
                let mut entries = Vec::new();
                loop {
                    parser.skip_ws_and_comments();
                    if parser.peek().is_none() {
                        break;
                    }
                    let key = match parser.parse_value()? {
                        PlistValue::String(s) => s,
                        _ => return Err(err("strings file key is not a string")),
                    };
                    parser.skip_ws_and_comments();
                    if parser.peek() != Some('=') {
                        return Err(err("expected '=' in strings file"));
                    }
                    parser.pos += 1;
                    let value = parser.parse_value()?;
                    parser.skip_ws_and_comments();
                    if parser.peek() == Some(';') {
                        parser.pos += 1;
                    }
                    entries.push((key, value));
                }
                return Ok(PlistValue::Dict(entries));
            }
        }
    }
    parser.parse_value()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PlistValue {
        PlistValue::Dict(vec![
            ("name".to_string(), PlistValue::String("calc".to_string())),
            ("count".to_string(), PlistValue::Int(42)),
            ("ratio".to_string(), PlistValue::Real(1.5)),
            ("flag".to_string(), PlistValue::Bool(true)),
            (
                "items".to_string(),
                PlistValue::Array(vec![
                    PlistValue::String("a".to_string()),
                    PlistValue::Int(-7),
                    PlistValue::Data(vec![1, 2, 3, 250]),
                ]),
            ),
            ("when".to_string(), PlistValue::Date(0.0)),
        ])
    }

    #[test]
    fn xml_round_trip() {
        let value = sample();
        let xml = write_xml(&value);
        let parsed = parse_xml(&xml).unwrap();
        assert_eq!(parsed, value);
    }

    #[test]
    fn binary_round_trip() {
        let value = sample();
        let bytes = write_binary(&value);
        assert!(bytes.starts_with(b"bplist00"));
        let parsed = parse_binary(&bytes).unwrap();
        assert_eq!(parsed, value);
    }

    #[test]
    fn openstep_and_strings_files() {
        let dict = parse_openstep("{ a = 1; b = (x, y); }").unwrap();
        assert_eq!(
            dict.dict_get("a"),
            Some(&PlistValue::String("1".to_string()))
        );
        let strings = parse_openstep("/* comment */\n\"key\" = \"value\";\nplain = other;").unwrap();
        assert_eq!(
            strings.dict_get("key"),
            Some(&PlistValue::String("value".to_string()))
        );
        assert_eq!(
            strings.dict_get("plain"),
            Some(&PlistValue::String("other".to_string()))
        );
    }

    #[test]
    fn iso8601_round_trip() {
        assert_eq!(parse_iso8601("2001-01-01T00:00:00Z").unwrap(), 0.0);
        assert_eq!(format_iso8601(0.0), "2001-01-01T00:00:00Z");
        let t = parse_iso8601("2026-12-02T03:04:05Z").unwrap();
        assert_eq!(format_iso8601(t), "2026-12-02T03:04:05Z");
    }

    #[test]
    fn base64_round_trip() {
        for bytes in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            let encoded = base64_encode(bytes);
            assert_eq!(base64_decode(&encoded).unwrap(), bytes.to_vec());
        }
    }
}
