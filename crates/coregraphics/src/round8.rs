//! Round 8 additions (Milestone 89): PDF content-stream parsing
//! with operator and graphics-state validation, Type 2 (CFF)
//! charstring execution over a parsed CFF font, an incremental
//! PNG image source that emits rows as compressed data arrives
//! (its own DEFLATE decoder, PNG filter reconstruction, and
//! Adam7 pass mapping), and pattern tiling with phase wrapping
//! (negative and fractional phases canonicalized, stamp plans
//! with source clipping).

use crate::{CGImage, CGPath, CGPathElement, CGPoint, CGRect};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round8Error {
    InvalidPdf { offset: usize, operator: Option<String>, reason: String },
    InvalidFont(String),
    InvalidImage(String),
    InvalidPattern(String),
}

impl fmt::Display for Round8Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPdf { offset, operator, reason } => write!(
                f,
                "invalid PDF content at byte {offset}{}: {reason}",
                operator.as_ref().map(|o| format!(" (operator {o})")).unwrap_or_default()
            ),
            Self::InvalidFont(r) => write!(f, "invalid font: {r}"),
            Self::InvalidImage(r) => write!(f, "invalid image: {r}"),
            Self::InvalidPattern(r) => write!(f, "invalid pattern: {r}"),
        }
    }
}

impl std::error::Error for Round8Error {}

pub type Round8Result<T> = Result<T, Round8Error>;

fn pdf_err(offset: usize, operator: Option<&str>, reason: impl Into<String>) -> Round8Error {
    Round8Error::InvalidPdf {
        offset,
        operator: operator.map(|s| s.to_string()),
        reason: reason.into(),
    }
}

// ---------- PDF content streams ----------

/// One PDF object in a content stream.
#[derive(Debug, Clone, PartialEq)]
pub enum PdfObject8 {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(String),
    String(Vec<u8>),
    HexString(Vec<u8>),
    Array(Vec<PdfObject8>),
    Dict(Vec<(String, PdfObject8)>),
    Ref(u32, u32),
}

impl PdfObject8 {
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Int(v) => Some(*v as f64),
            Self::Real(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_name(&self) -> Option<&str> {
        match self {
            Self::Name(n) => Some(n),
            _ => None,
        }
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_) | Self::HexString(_))
    }
}

/// One parsed content-stream operation.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfOperation8 {
    pub operator: String,
    pub operands: Vec<PdfObject8>,
    /// Byte offset of the operator in the stream.
    pub offset: usize,
    /// Inline-image data length when the operator is `BI`.
    pub inline_image_bytes: Option<usize>,
}

/// Statistics gathered while validating a content stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PdfStreamStats8 {
    pub operations: usize,
    pub path_segments: usize,
    pub painting_ops: usize,
    pub text_show_ops: usize,
    pub xobject_ops: usize,
    pub shading_ops: usize,
    pub inline_images: usize,
    pub inline_image_bytes: usize,
    pub max_graphics_depth: usize,
    pub marked_content_ops: usize,
}

/// A parsed and validated content stream.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfContentStream8 {
    pub operations: Vec<PdfOperation8>,
    pub stats: PdfStreamStats8,
}

struct Lexer8<'a> {
    bytes: &'a [u8],
    pos: usize,
}

fn is_ws8(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim8(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

impl<'a> Lexer8<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws_comments(&mut self) {
        loop {
            while self.pos < self.bytes.len() && is_ws8(self.bytes[self.pos]) {
                self.pos += 1;
            }
            if self.pos < self.bytes.len() && self.bytes[self.pos] == b'%' {
                while self.pos < self.bytes.len()
                    && !matches!(self.bytes[self.pos], b'\n' | b'\r')
                {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_name(&mut self) -> Round8Result<String> {
        let start = self.pos;
        self.pos += 1; // '/'
        let mut name = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if is_ws8(b) || is_delim8(b) {
                break;
            }
            if b == b'#' {
                let hex = self
                    .bytes
                    .get(self.pos + 1..self.pos + 3)
                    .ok_or_else(|| pdf_err(start, None, "truncated # escape in name"))?;
                let text = std::str::from_utf8(hex)
                    .map_err(|_| pdf_err(start, None, "bad # escape in name"))?;
                let value = u8::from_str_radix(text, 16)
                    .map_err(|_| pdf_err(start, None, "bad # escape in name"))?;
                name.push(value);
                self.pos += 3;
            } else {
                name.push(b);
                self.pos += 1;
            }
        }
        if name.is_empty() {
            return Err(pdf_err(start, None, "empty name"));
        }
        String::from_utf8(name).map_err(|_| pdf_err(start, None, "name is not UTF-8"))
    }

    fn parse_literal_string(&mut self) -> Round8Result<Vec<u8>> {
        let start = self.pos;
        self.pos += 1; // '('
        let mut depth = 1usize;
        let mut out = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'\\' => {
                    let Some(&e) = self.bytes.get(self.pos) else {
                        break;
                    };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'(' => out.push(b'('),
                        b')' => out.push(b')'),
                        b'\\' => out.push(b'\\'),
                        b'\n' => {}
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'0'..=b'7' => {
                            let mut value = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(d @ b'0'..=b'7') => {
                                        value = value * 8 + (d - b'0') as u32;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push((value & 0xff) as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(b);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                    out.push(b);
                }
                _ => out.push(b),
            }
        }
        Err(pdf_err(start, None, "unterminated literal string"))
    }

    fn parse_hex_string(&mut self) -> Round8Result<Vec<u8>> {
        let start = self.pos;
        self.pos += 1; // '<'
        let mut digits = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'>' => {
                    if digits.len() % 2 == 1 {
                        digits.push(b'0');
                    }
                    let mut out = Vec::with_capacity(digits.len() / 2);
                    for pair in digits.chunks_exact(2) {
                        let text = std::str::from_utf8(pair).unwrap();
                        out.push(
                            u8::from_str_radix(text, 16)
                                .map_err(|_| pdf_err(start, None, "bad hex string"))?,
                        );
                    }
                    return Ok(out);
                }
                b if is_ws8(b) => {}
                b if b.is_ascii_hexdigit() => digits.push(b),
                _ => return Err(pdf_err(start, None, "bad character in hex string")),
            }
        }
        Err(pdf_err(start, None, "unterminated hex string"))
    }

    fn parse_word(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if is_ws8(b) || is_delim8(b) {
                break;
            }
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn parse_number_or_ref(&mut self, word: &str, start: usize) -> Round8Result<PdfObject8> {
        let is_real = word.contains('.');
        if !is_real {
            if let Ok(first) = word.parse::<i64>() {
                // Look ahead for "<gen> R".
                let saved = self.pos;
                self.skip_ws_comments();
                let gen_start = self.pos;
                let gen_word = self.parse_word();
                if let Ok(gen) = gen_word.parse::<i64>() {
                    self.skip_ws_comments();
                    if self.peek() == Some(b'R') {
                        let after = self.bytes.get(self.pos + 1).copied();
                        if after.is_none() || after.map(is_ws8).unwrap_or(true) || after.map(is_delim8).unwrap_or(false) {
                            self.pos += 1;
                            if first < 0 || gen < 0 {
                                return Err(pdf_err(start, None, "negative object reference"));
                            }
                            return Ok(PdfObject8::Ref(first as u32, gen as u32));
                        }
                    }
                }
                self.pos = saved;
                let _ = gen_start;
                return Ok(PdfObject8::Int(first));
            }
        }
        word.parse::<f64>()
            .map(PdfObject8::Real)
            .map_err(|_| pdf_err(start, None, format!("bad number {word}")))
    }

    fn parse_object(&mut self) -> Round8Result<Option<PdfObject8>> {
        self.skip_ws_comments();
        let start = self.pos;
        let Some(b) = self.peek() else {
            return Ok(None);
        };
        match b {
            b'/' => Ok(Some(PdfObject8::Name(self.parse_name()?))),
            b'(' => Ok(Some(PdfObject8::String(self.parse_literal_string()?))),
            b'<' => {
                if self.bytes.get(self.pos + 1) == Some(&b'<') {
                    self.pos += 2;
                    let mut entries = Vec::new();
                    loop {
                        self.skip_ws_comments();
                        if self.bytes.get(self.pos..self.pos + 2) == Some(b">>") {
                            self.pos += 2;
                            break;
                        }
                        if self.peek() != Some(b'/') {
                            return Err(pdf_err(self.pos, None, "dictionary key must be a name"));
                        }
                        let key = self.parse_name()?;
                        let value = self
                            .parse_object()?
                            .ok_or_else(|| pdf_err(start, None, "dictionary value missing"))?;
                        entries.push((key, value));
                    }
                    Ok(Some(PdfObject8::Dict(entries)))
                } else {
                    Ok(Some(PdfObject8::HexString(self.parse_hex_string()?)))
                }
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws_comments();
                    match self.peek() {
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        None => return Err(pdf_err(start, None, "unterminated array")),
                        _ => {
                            // Operators cannot appear inside an array.
                            let saved = self.pos;
                            match self.parse_object()? {
                                Some(obj) => items.push(obj),
                                None => return Err(pdf_err(start, None, "unterminated array")),
                            }
                            let _ = saved;
                        }
                    }
                }
                Ok(Some(PdfObject8::Array(items)))
            }
            b']' | b'>' | b')' => Err(pdf_err(start, None, "unexpected delimiter")),
            _ => {
                let word = self.parse_word();
                match word.as_str() {
                    "true" => Ok(Some(PdfObject8::Bool(true))),
                    "false" => Ok(Some(PdfObject8::Bool(false))),
                    "null" => Ok(Some(PdfObject8::Null)),
                    "" => Err(pdf_err(start, None, "unexpected character")),
                    _ => {
                        let first = word.as_bytes()[0];
                        if first.is_ascii_digit()
                            || matches!(first, b'+' | b'-' | b'.')
                        {
                            Ok(Some(self.parse_number_or_ref(&word, start)?))
                        } else {
                            // A bare keyword: an operator. Rewind so
                            // the caller can read it as one.
                            self.pos = start;
                            Ok(None)
                        }
                    }
                }
            }
        }
    }

    fn parse_operator(&mut self) -> Round8Result<Option<(String, usize)>> {
        self.skip_ws_comments();
        let start = self.pos;
        if self.pos >= self.bytes.len() {
            return Ok(None);
        }
        let word = self.parse_word();
        if word.is_empty() {
            return Err(pdf_err(start, None, "expected an operator"));
        }
        Ok(Some((word, start)))
    }

    /// After `ID`, inline-image data runs to a whitespace-
    /// delimited `EI`. Exactly one whitespace byte follows ID.
    fn read_inline_image_data(&mut self, id_offset: usize) -> Round8Result<usize> {
        match self.peek() {
            Some(b) if is_ws8(b) => self.pos += 1,
            _ => return Err(pdf_err(id_offset, Some("ID"), "ID must be followed by one whitespace byte")),
        }
        let data_start = self.pos;
        let mut i = data_start;
        while i + 1 < self.bytes.len() {
            if self.bytes[i] == b'E' && self.bytes[i + 1] == b'I' {
                let before_ok = i > data_start && is_ws8(self.bytes[i - 1]);
                let after = self.bytes.get(i + 2).copied();
                let after_ok = after.is_none()
                    || after.map(is_ws8).unwrap_or(false)
                    || after.map(is_delim8).unwrap_or(false);
                if before_ok && after_ok {
                    let len = i - 1 - data_start;
                    self.pos = i + 2;
                    return Ok(len);
                }
            }
            i += 1;
        }
        Err(pdf_err(id_offset, Some("ID"), "inline image data has no EI terminator"))
    }
}

struct StreamValidator8 {
    graphics_depth: usize,
    in_text: bool,
    path_started: bool,
    path_segments: usize,
    clip_pending: bool,
    marked_depth: usize,
    compat_depth: usize,
    stats: PdfStreamStats8,
}

impl StreamValidator8 {
    fn new() -> Self {
        Self {
            graphics_depth: 0,
            in_text: false,
            path_started: false,
            path_segments: 0,
            clip_pending: false,
            marked_depth: 0,
            compat_depth: 0,
            stats: PdfStreamStats8::default(),
        }
    }

    fn numbers(&self, op: &PdfOperation8, count: usize) -> Round8Result<Vec<f64>> {
        if op.operands.len() != count {
            return Err(pdf_err(
                op.offset,
                Some(&op.operator),
                format!("expects {count} operands, got {}", op.operands.len()),
            ));
        }
        let mut out = Vec::with_capacity(count);
        for operand in &op.operands {
            match operand.as_number() {
                Some(v) if v.is_finite() => out.push(v),
                _ => {
                    return Err(pdf_err(
                        op.offset,
                        Some(&op.operator),
                        "operand must be a finite number",
                    ))
                }
            }
        }
        Ok(out)
    }

    fn no_operands(&self, op: &PdfOperation8) -> Round8Result<()> {
        if op.operands.is_empty() {
            Ok(())
        } else {
            Err(pdf_err(
                op.offset,
                Some(&op.operator),
                format!("expects no operands, got {}", op.operands.len()),
            ))
        }
    }

    fn one_name(&self, op: &PdfOperation8) -> Round8Result<()> {
        if op.operands.len() == 1 && op.operands[0].as_name().is_some() {
            Ok(())
        } else {
            Err(pdf_err(op.offset, Some(&op.operator), "expects one name operand"))
        }
    }

    fn require_text(&self, op: &PdfOperation8) -> Round8Result<()> {
        if self.in_text {
            Ok(())
        } else {
            Err(pdf_err(op.offset, Some(&op.operator), "operator is only valid inside a text object"))
        }
    }

    fn validate(&mut self, op: &PdfOperation8) -> Round8Result<()> {
        let name = op.operator.as_str();
        let painting = matches!(
            name,
            "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n"
        );
        if self.clip_pending && !painting {
            return Err(pdf_err(
                op.offset,
                Some(name),
                "clipping operator W/W* must be followed by a path-painting operator",
            ));
        }
        match name {
            "q" => {
                self.no_operands(op)?;
                self.graphics_depth += 1;
                self.stats.max_graphics_depth =
                    self.stats.max_graphics_depth.max(self.graphics_depth);
            }
            "Q" => {
                self.no_operands(op)?;
                if self.graphics_depth == 0 {
                    return Err(pdf_err(op.offset, Some(name), "Q without a matching q"));
                }
                self.graphics_depth -= 1;
            }
            "cm" => {
                self.numbers(op, 6)?;
            }
            "w" => {
                let v = self.numbers(op, 1)?;
                if v[0] < 0.0 {
                    return Err(pdf_err(op.offset, Some(name), "line width cannot be negative"));
                }
            }
            "J" | "j" => {
                let v = self.numbers(op, 1)?;
                if !(0.0..=2.0).contains(&v[0]) || v[0].fract() != 0.0 {
                    return Err(pdf_err(op.offset, Some(name), "cap/join style must be 0, 1, or 2"));
                }
            }
            "M" => {
                let v = self.numbers(op, 1)?;
                if v[0] < 1.0 {
                    return Err(pdf_err(op.offset, Some(name), "miter limit must be at least 1"));
                }
            }
            "d" => {
                if op.operands.len() != 2 {
                    return Err(pdf_err(op.offset, Some(name), "d expects a dash array and a phase"));
                }
                match &op.operands[0] {
                    PdfObject8::Array(items) => {
                        for item in items {
                            match item.as_number() {
                                Some(v) if v >= 0.0 && v.is_finite() => {}
                                _ => {
                                    return Err(pdf_err(
                                        op.offset,
                                        Some(name),
                                        "dash array entries must be non-negative numbers",
                                    ))
                                }
                            }
                        }
                    }
                    _ => return Err(pdf_err(op.offset, Some(name), "dash pattern must be an array")),
                }
                if op.operands[1].as_number().is_none() {
                    return Err(pdf_err(op.offset, Some(name), "dash phase must be a number"));
                }
            }
            "ri" | "gs" | "CS" | "cs" | "Do" | "sh" | "MP" | "BMC" => {
                self.one_name(op)?;
                match name {
                    "Do" => self.stats.xobject_ops += 1,
                    "sh" => self.stats.shading_ops += 1,
                    "BMC" => {
                        self.marked_depth += 1;
                        self.stats.marked_content_ops += 1;
                    }
                    "MP" => self.stats.marked_content_ops += 1,
                    _ => {}
                }
            }
            "i" => {
                let v = self.numbers(op, 1)?;
                if v[0] < 0.0 {
                    return Err(pdf_err(op.offset, Some(name), "flatness cannot be negative"));
                }
            }
            "SC" | "SCN" | "sc" | "scn" => {
                if op.operands.is_empty() {
                    return Err(pdf_err(op.offset, Some(name), "color operator needs components"));
                }
                for (idx, operand) in op.operands.iter().enumerate() {
                    let last = idx + 1 == op.operands.len();
                    match operand.as_number() {
                        Some(v) if v.is_finite() => {}
                        _ if last && operand.as_name().is_some() && matches!(name, "SCN" | "scn") => {}
                        _ => {
                            return Err(pdf_err(
                                op.offset,
                                Some(name),
                                "color components must be numbers (SCN/scn may end with a pattern name)",
                            ))
                        }
                    }
                }
            }
            "G" | "g" => {
                let v = self.numbers(op, 1)?;
                if !(0.0..=1.0).contains(&v[0]) {
                    return Err(pdf_err(op.offset, Some(name), "gray component must be in 0..=1"));
                }
            }
            "RG" | "rg" => {
                let v = self.numbers(op, 3)?;
                if v.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    return Err(pdf_err(op.offset, Some(name), "RGB components must be in 0..=1"));
                }
            }
            "K" | "k" => {
                let v = self.numbers(op, 4)?;
                if v.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    return Err(pdf_err(op.offset, Some(name), "CMYK components must be in 0..=1"));
                }
            }
            "m" | "l" => {
                self.numbers(op, 2)?;
                if name == "m" {
                    self.path_started = true;
                } else {
                    if !self.path_started {
                        return Err(pdf_err(op.offset, Some(name), "lineto without a current point"));
                    }
                    self.path_segments += 1;
                }
            }
            "c" => {
                self.numbers(op, 6)?;
                if !self.path_started {
                    return Err(pdf_err(op.offset, Some(name), "curveto without a current point"));
                }
                self.path_segments += 1;
            }
            "v" | "y" => {
                self.numbers(op, 4)?;
                if !self.path_started {
                    return Err(pdf_err(op.offset, Some(name), "curveto without a current point"));
                }
                self.path_segments += 1;
            }
            "h" => {
                self.no_operands(op)?;
                if !self.path_started {
                    return Err(pdf_err(op.offset, Some(name), "closepath without a current point"));
                }
                self.path_segments += 1;
            }
            "re" => {
                self.numbers(op, 4)?;
                self.path_started = true;
                self.path_segments += 4;
            }
            "W" | "W*" => {
                self.no_operands(op)?;
                if !self.path_started {
                    return Err(pdf_err(op.offset, Some(name), "clipping operator needs a current path"));
                }
                self.clip_pending = true;
            }
            "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
                self.no_operands(op)?;
                if name != "n" && !self.path_started {
                    return Err(pdf_err(op.offset, Some(name), "painting operator needs a current path"));
                }
                self.stats.painting_ops += 1;
                self.path_started = false;
                self.path_segments = 0;
                self.clip_pending = false;
            }
            "BT" => {
                self.no_operands(op)?;
                if self.in_text {
                    return Err(pdf_err(op.offset, Some(name), "BT inside a text object"));
                }
                self.in_text = true;
            }
            "ET" => {
                self.no_operands(op)?;
                if !self.in_text {
                    return Err(pdf_err(op.offset, Some(name), "ET without a matching BT"));
                }
                self.in_text = false;
            }
            "Tc" | "Tw" | "TL" | "Ts" => {
                self.numbers(op, 1)?;
            }
            "Tz" => {
                let v = self.numbers(op, 1)?;
                if v[0] == 0.0 {
                    return Err(pdf_err(op.offset, Some(name), "horizontal scaling cannot be zero"));
                }
            }
            "Tf" => {
                if op.operands.len() != 2 || op.operands[0].as_name().is_none() {
                    return Err(pdf_err(op.offset, Some(name), "Tf expects a font name and a size"));
                }
                match op.operands[1].as_number() {
                    Some(size) if size > 0.0 => {}
                    _ => return Err(pdf_err(op.offset, Some(name), "font size must be positive")),
                }
            }
            "Tr" => {
                let v = self.numbers(op, 1)?;
                if !(0.0..=7.0).contains(&v[0]) || v[0].fract() != 0.0 {
                    return Err(pdf_err(op.offset, Some(name), "render mode must be an integer 0..=7"));
                }
            }
            "Td" | "TD" => {
                self.require_text(op)?;
                self.numbers(op, 2)?;
            }
            "Tm" => {
                self.require_text(op)?;
                self.numbers(op, 6)?;
            }
            "T*" => {
                self.require_text(op)?;
                self.no_operands(op)?;
            }
            "Tj" | "'" => {
                self.require_text(op)?;
                if op.operands.len() != 1 || !op.operands[0].is_string() {
                    return Err(pdf_err(op.offset, Some(name), "text-showing operator expects one string"));
                }
                self.stats.text_show_ops += 1;
            }
            "\"" => {
                self.require_text(op)?;
                if op.operands.len() != 3
                    || op.operands[0].as_number().is_none()
                    || op.operands[1].as_number().is_none()
                    || !op.operands[2].is_string()
                {
                    return Err(pdf_err(op.offset, Some(name), "\" expects word spacing, char spacing, and a string"));
                }
                self.stats.text_show_ops += 1;
            }
            "TJ" => {
                self.require_text(op)?;
                if op.operands.len() != 1 {
                    return Err(pdf_err(op.offset, Some(name), "TJ expects one array"));
                }
                match &op.operands[0] {
                    PdfObject8::Array(items) => {
                        for item in items {
                            if !item.is_string() && item.as_number().is_none() {
                                return Err(pdf_err(
                                    op.offset,
                                    Some(name),
                                    "TJ array entries must be strings or numbers",
                                ));
                            }
                        }
                    }
                    _ => return Err(pdf_err(op.offset, Some(name), "TJ expects one array")),
                }
                self.stats.text_show_ops += 1;
            }
            "DP" | "BDC" => {
                if op.operands.len() != 2 || op.operands[0].as_name().is_none() {
                    return Err(pdf_err(op.offset, Some(name), "marked-content operator expects a tag and properties"));
                }
                match &op.operands[1] {
                    PdfObject8::Dict(_) | PdfObject8::Name(_) => {}
                    _ => {
                        return Err(pdf_err(
                            op.offset,
                            Some(name),
                            "marked-content properties must be a dictionary or a name",
                        ))
                    }
                }
                if name == "BDC" {
                    self.marked_depth += 1;
                }
                self.stats.marked_content_ops += 1;
            }
            "EMC" => {
                self.no_operands(op)?;
                if self.marked_depth == 0 {
                    return Err(pdf_err(op.offset, Some(name), "EMC without a matching BMC/BDC"));
                }
                self.marked_depth -= 1;
                self.stats.marked_content_ops += 1;
            }
            "BX" => {
                self.no_operands(op)?;
                self.compat_depth += 1;
            }
            "EX" => {
                self.no_operands(op)?;
                if self.compat_depth == 0 {
                    return Err(pdf_err(op.offset, Some(name), "EX without a matching BX"));
                }
                self.compat_depth -= 1;
            }
            "BI" => {
                if op.inline_image_bytes.is_none() {
                    return Err(pdf_err(op.offset, Some(name), "inline image without data"));
                }
                self.stats.inline_images += 1;
                self.stats.inline_image_bytes += op.inline_image_bytes.unwrap_or(0);
            }
            "d0" => {
                self.numbers(op, 2)?;
            }
            "d1" => {
                self.numbers(op, 6)?;
            }
            _ => {
                return Err(pdf_err(op.offset, Some(name), "unknown content-stream operator"));
            }
        }
        self.stats.operations += 1;
        Ok(())
    }

    fn finish(&mut self, end: usize) -> Round8Result<()> {
        if self.graphics_depth != 0 {
            return Err(pdf_err(end, None, "unbalanced q/Q at end of stream"));
        }
        if self.in_text {
            return Err(pdf_err(end, None, "unterminated text object at end of stream"));
        }
        if self.clip_pending {
            return Err(pdf_err(end, None, "clipping operator not followed by painting"));
        }
        if self.marked_depth != 0 {
            return Err(pdf_err(end, None, "unterminated marked content at end of stream"));
        }
        if self.compat_depth != 0 {
            return Err(pdf_err(end, None, "unterminated compatibility section at end of stream"));
        }
        self.stats.path_segments = self.path_segments;
        Ok(())
    }
}

/// Parse and validate a PDF content stream: operands and
/// operators are lexed (names with # escapes, literal and hex
/// strings, arrays, dictionaries, indirect references, inline
/// images), then every operator is checked for operand count
/// and type, numeric ranges, and graphics-state discipline
/// (q/Q balance, text-object nesting, clipping followed by
/// painting, marked-content and compatibility nesting).
pub fn parse_pdf_content_stream8(bytes: &[u8]) -> Round8Result<PdfContentStream8> {
    let mut lexer = Lexer8::new(bytes);
    let mut validator = StreamValidator8::new();
    let mut operations = Vec::new();
    let mut operands: Vec<PdfObject8> = Vec::new();
    let mut path_segments_total = 0usize;
    loop {
        lexer.skip_ws_comments();
        if lexer.pos >= bytes.len() {
            break;
        }
        // Try an operand first; a bare keyword comes back as an
        // operator.
        let saved = lexer.pos;
        match lexer.parse_object()? {
            Some(obj) => {
                operands.push(obj);
                continue;
            }
            None => {
                lexer.pos = saved;
            }
        }
        let Some((operator, offset)) = lexer.parse_operator()? else {
            break;
        };
        if operator == "BI" {
            if !operands.is_empty() {
                return Err(pdf_err(offset, Some("BI"), "BI takes no preceding operands"));
            }
            // Inline image dictionary: name/value pairs up to ID.
            let mut entries: Vec<(String, PdfObject8)> = Vec::new();
            loop {
                lexer.skip_ws_comments();
                if lexer.peek() == Some(b'/') {
                    let key = lexer.parse_name()?;
                    let value = lexer
                        .parse_object()?
                        .ok_or_else(|| pdf_err(offset, Some("BI"), "inline image value missing"))?;
                    entries.push((key, value));
                } else {
                    break;
                }
            }
            let (id_operator, id_offset) = lexer
                .parse_operator()?
                .ok_or_else(|| pdf_err(offset, Some("BI"), "inline image missing ID"))?;
            if id_operator != "ID" {
                return Err(pdf_err(id_offset, Some(&id_operator), "inline image dictionary must end with ID"));
            }
            let data_len = lexer.read_inline_image_data(id_offset)?;
            let op = PdfOperation8 {
                operator: "BI".to_string(),
                operands: vec![PdfObject8::Dict(entries)],
                offset,
                inline_image_bytes: Some(data_len),
            };
            validator.validate(&op)?;
            operations.push(op);
            continue;
        }
        if operator == "ID" || operator == "EI" {
            return Err(pdf_err(offset, Some(&operator), "ID/EI outside an inline image"));
        }
        let before_segments = validator.path_segments;
        let op = PdfOperation8 {
            operator,
            operands: std::mem::take(&mut operands),
            offset,
            inline_image_bytes: None,
        };
        validator.validate(&op)?;
        if validator.path_segments >= before_segments {
            path_segments_total += validator.path_segments - before_segments;
        }
        operations.push(op);
    }
    if !operands.is_empty() {
        return Err(pdf_err(bytes.len(), None, "operands left without an operator"));
    }
    validator.finish(bytes.len())?;
    let mut stats = validator.stats;
    stats.path_segments = path_segments_total;
    Ok(PdfContentStream8 { operations, stats })
}

// ---------- Type 2 charstrings and CFF ----------

/// One hint stem: an absolute position and width on one axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stem8 {
    pub horizontal: bool,
    pub position: f64,
    pub width: f64,
}

/// The result of executing one Type 2 charstring.
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphExecution8 {
    /// Advance width in glyph-space units (default + width
    /// operand when the charstring carries one).
    pub width: f64,
    pub path: CGPath,
    pub stems: Vec<Stem8>,
    pub operators: usize,
    pub subr_calls: usize,
    pub hint_masks: usize,
}

fn subr_bias8(count: usize) -> i64 {
    if count < 1240 {
        107
    } else if count < 33900 {
        1131
    } else {
        32768
    }
}

struct CharstringVm8<'a> {
    local_subrs: &'a [Vec<u8>],
    global_subrs: &'a [Vec<u8>],
    nominal_width: f64,
    stack: Vec<f64>,
    transient: [f64; 32],
    path: CGPath,
    x: f64,
    y: f64,
    contour_open: bool,
    width: Option<f64>,
    width_decided: bool,
    stems: Vec<Stem8>,
    stem_count: usize,
    operators: usize,
    subr_calls: usize,
    hint_masks: usize,
    instructions: usize,
    rng_state: u64,
}

const MAX_STACK8: usize = 48;
const MAX_SUBR_DEPTH8: usize = 10;
const MAX_INSTRUCTIONS8: usize = 100_000;

impl<'a> CharstringVm8<'a> {
    fn new(
        local_subrs: &'a [Vec<u8>],
        global_subrs: &'a [Vec<u8>],
        nominal_width: f64,
    ) -> Self {
        Self {
            local_subrs,
            global_subrs,
            nominal_width,
            stack: Vec::new(),
            transient: [0.0; 32],
            path: CGPath::new(),
            x: 0.0,
            y: 0.0,
            contour_open: false,
            width: None,
            width_decided: false,
            stems: Vec::new(),
            stem_count: 0,
            operators: 0,
            subr_calls: 0,
            hint_masks: 0,
            instructions: 0,
            rng_state: 0x2545_f491_4f6c_dd1d,
        }
    }

    fn err(&self, reason: impl Into<String>) -> Round8Error {
        Round8Error::InvalidFont(reason.into())
    }

    fn push(&mut self, value: f64) -> Round8Result<()> {
        if self.stack.len() >= MAX_STACK8 {
            return Err(self.err("charstring stack overflow"));
        }
        self.stack.push(value);
        Ok(())
    }

    fn pop(&mut self) -> Round8Result<f64> {
        self.stack
            .pop()
            .ok_or_else(|| self.err("charstring stack underflow"))
    }

    fn pop_n(&mut self, n: usize) -> Round8Result<Vec<f64>> {
        if self.stack.len() < n {
            return Err(self.err("charstring stack underflow"));
        }
        let at = self.stack.len() - n;
        Ok(self.stack.drain(at..).collect())
    }

    /// On the first stack-clearing operator, an odd argument
    /// count means the first argument is the width difference.
    /// `expected` is the argument count without a width.
    fn take_width(&mut self, expected: usize) -> Round8Result<()> {
        if self.width_decided {
            return Ok(());
        }
        if self.stack.len() == expected + 1 {
            let w = self.stack.remove(0);
            self.width = Some(self.nominal_width + w);
        } else if self.stack.len() != expected {
            return Err(self.err(format!(
                "expected {expected} or {} arguments, got {}",
                expected + 1,
                self.stack.len()
            )));
        }
        self.width_decided = true;
        Ok(())
    }

    fn take_width_stems(&mut self) -> Round8Result<()> {
        if self.width_decided {
            return Ok(());
        }
        if self.stack.len() % 2 == 1 {
            let w = self.stack.remove(0);
            self.width = Some(self.nominal_width + w);
        }
        self.width_decided = true;
        Ok(())
    }

    fn move_to(&mut self, dx: f64, dy: f64) {
        if self.contour_open {
            self.path.close();
        }
        self.x += dx;
        self.y += dy;
        self.path
            .move_to(CGPoint::new(self.x as f32, self.y as f32));
        self.contour_open = true;
    }

    fn line_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.path
            .add_line_to(CGPoint::new(self.x as f32, self.y as f32));
    }

    fn curve_to(&mut self, dx1: f64, dy1: f64, dx2: f64, dy2: f64, dx3: f64, dy3: f64) {
        let c1 = CGPoint::new((self.x + dx1) as f32, (self.y + dy1) as f32);
        let c2 = CGPoint::new((self.x + dx1 + dx2) as f32, (self.y + dy1 + dy2) as f32);
        self.x += dx1 + dx2 + dx3;
        self.y += dy1 + dy2 + dy3;
        let end = CGPoint::new(self.x as f32, self.y as f32);
        self.path.add_curve_to(c1, c2, end);
    }

    fn add_stems(&mut self, horizontal: bool, args: &[f64]) -> Round8Result<()> {
        if args.len() % 2 != 0 {
            return Err(self.err("stem arguments must come in pairs"));
        }
        let mut position = 0.0;
        for pair in args.chunks_exact(2) {
            position += pair[0];
            self.stems.push(Stem8 {
                horizontal,
                position,
                width: pair[1],
            });
            position += pair[1];
            self.stem_count += 1;
        }
        Ok(())
    }

    fn read_number(&mut self, bytes: &[u8], pos: &mut usize) -> Round8Result<Option<f64>> {
        let Some(&b) = bytes.get(*pos) else {
            return Ok(None);
        };
        let value = match b {
            28 => {
                let hi = *bytes.get(*pos + 1).ok_or_else(|| self.err("truncated charstring number"))?;
                let lo = *bytes.get(*pos + 2).ok_or_else(|| self.err("truncated charstring number"))?;
                *pos += 3;
                i16::from_be_bytes([hi, lo]) as f64
            }
            32..=246 => {
                *pos += 1;
                b as f64 - 139.0
            }
            247..=250 => {
                let next = *bytes.get(*pos + 1).ok_or_else(|| self.err("truncated charstring number"))?;
                *pos += 2;
                (b as f64 - 247.0) * 256.0 + next as f64 + 108.0
            }
            251..=254 => {
                let next = *bytes.get(*pos + 1).ok_or_else(|| self.err("truncated charstring number"))?;
                *pos += 2;
                -((b as f64 - 251.0) * 256.0 + next as f64 + 108.0)
            }
            255 => {
                let raw = bytes
                    .get(*pos + 1..*pos + 5)
                    .ok_or_else(|| self.err("truncated charstring number"))?;
                *pos += 5;
                i32::from_be_bytes(raw.try_into().unwrap()) as f64 / 65536.0
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    fn execute(&mut self, bytes: &[u8], depth: usize) -> Round8Result<bool> {
        let mut pos = 0usize;
        while pos < bytes.len() {
            self.instructions += 1;
            if self.instructions > MAX_INSTRUCTIONS8 {
                return Err(self.err("charstring instruction limit exceeded"));
            }
            if let Some(number) = self.read_number(bytes, &mut pos)? {
                self.push(number)?;
                continue;
            }
            let op = bytes[pos];
            pos += 1;
            self.operators += 1;
            match op {
                1 | 18 => {
                    // hstem / hstemhm
                    self.take_width_stems()?;
                    let args = self.pop_n(self.stack.len())?;
                    self.add_stems(true, &args)?;
                }
                3 | 23 => {
                    self.take_width_stems()?;
                    let args = self.pop_n(self.stack.len())?;
                    self.add_stems(false, &args)?;
                }
                4 => {
                    self.take_width(1)?;
                    let dy = self.pop()?;
                    self.move_to(0.0, dy);
                }
                5 => {
                    if self.stack.len() % 2 != 0 || self.stack.is_empty() {
                        return Err(self.err("rlineto needs argument pairs"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    for pair in args.chunks_exact(2) {
                        self.line_to(pair[0], pair[1]);
                    }
                }
                6 => {
                    if self.stack.is_empty() {
                        return Err(self.err("hlineto needs arguments"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    for (i, &v) in args.iter().enumerate() {
                        if i % 2 == 0 {
                            self.line_to(v, 0.0);
                        } else {
                            self.line_to(0.0, v);
                        }
                    }
                }
                7 => {
                    if self.stack.is_empty() {
                        return Err(self.err("vlineto needs arguments"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    for (i, &v) in args.iter().enumerate() {
                        if i % 2 == 0 {
                            self.line_to(0.0, v);
                        } else {
                            self.line_to(v, 0.0);
                        }
                    }
                }
                8 => {
                    if self.stack.len() % 6 != 0 || self.stack.is_empty() {
                        return Err(self.err("rrcurveto needs groups of six"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    for c in args.chunks_exact(6) {
                        self.curve_to(c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                }
                10 | 29 => {
                    if depth >= MAX_SUBR_DEPTH8 {
                        return Err(self.err("subroutine nesting too deep"));
                    }
                    let raw = self.pop()?;
                    let subrs = if op == 10 { self.local_subrs } else { self.global_subrs };
                    let index = raw as i64 + subr_bias8(subrs.len());
                    if index < 0 || index as usize >= subrs.len() {
                        return Err(self.err(format!("subroutine index {index} out of range")));
                    }
                    self.subr_calls += 1;
                    let subr = subrs[index as usize].clone();
                    if self.execute(&subr, depth + 1)? {
                        return Ok(true);
                    }
                }
                11 => return Ok(false),
                14 => {
                    if !self.width_decided {
                        match self.stack.len() {
                            0 => {}
                            1 => {
                                let w = self.pop()?;
                                self.width = Some(self.nominal_width + w);
                            }
                            4 | 5 => {
                                return Err(self.err("seac endchar is not supported"));
                            }
                            n => {
                                return Err(self.err(format!(
                                    "endchar with {n} arguments is invalid"
                                )))
                            }
                        }
                        self.width_decided = true;
                    } else if !self.stack.is_empty() {
                        return Err(self.err("endchar with leftover stack arguments"));
                    }
                    if self.contour_open {
                        self.path.close();
                        self.contour_open = false;
                    }
                    return Ok(true);
                }
                19 | 20 => {
                    // hintmask / cntrmask: any stems still on the
                    // stack are vstemhm-style pairs first.
                    if !self.stack.is_empty() {
                        self.take_width_stems()?;
                        let args = self.pop_n(self.stack.len())?;
                        self.add_stems(false, &args)?;
                    }
                    let mask_bytes = self.stem_count.div_ceil(8);
                    if pos + mask_bytes > bytes.len() {
                        return Err(self.err("hint mask runs past the charstring"));
                    }
                    pos += mask_bytes;
                    self.hint_masks += 1;
                }
                21 => {
                    self.take_width(2)?;
                    let args = self.pop_n(2)?;
                    self.move_to(args[0], args[1]);
                }
                22 => {
                    self.take_width(1)?;
                    let dx = self.pop()?;
                    self.move_to(dx, 0.0);
                }
                24 => {
                    // rcurveline: curves then one line.
                    if self.stack.len() < 8 || (self.stack.len() - 2) % 6 != 0 {
                        return Err(self.err("rcurveline argument count is invalid"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    let split = args.len() - 2;
                    for c in args[..split].chunks_exact(6) {
                        self.curve_to(c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                    self.line_to(args[split], args[split + 1]);
                }
                25 => {
                    // rlinecurve: lines then one curve.
                    if self.stack.len() < 8 || (self.stack.len() - 6) % 2 != 0 {
                        return Err(self.err("rlinecurve argument count is invalid"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    let split = args.len() - 6;
                    for pair in args[..split].chunks_exact(2) {
                        self.line_to(pair[0], pair[1]);
                    }
                    let c = &args[split..];
                    self.curve_to(c[0], c[1], c[2], c[3], c[4], c[5]);
                }
                26 => {
                    // vvcurveto: optional dx1, then groups of 4.
                    let mut args = self.pop_n(self.stack.len())?;
                    let mut dx1 = 0.0;
                    if args.len() % 4 == 1 {
                        dx1 = args.remove(0);
                    }
                    if args.len() % 4 != 0 || args.is_empty() {
                        return Err(self.err("vvcurveto argument count is invalid"));
                    }
                    for (i, c) in args.chunks_exact(4).enumerate() {
                        let first_dx = if i == 0 { dx1 } else { 0.0 };
                        self.curve_to(first_dx, c[0], c[1], c[2], 0.0, c[3]);
                    }
                }
                27 => {
                    let mut args = self.pop_n(self.stack.len())?;
                    let mut dy1 = 0.0;
                    if args.len() % 4 == 1 {
                        dy1 = args.remove(0);
                    }
                    if args.len() % 4 != 0 || args.is_empty() {
                        return Err(self.err("hhcurveto argument count is invalid"));
                    }
                    for (i, c) in args.chunks_exact(4).enumerate() {
                        let first_dy = if i == 0 { dy1 } else { 0.0 };
                        self.curve_to(c[0], first_dy, c[1], c[2], c[3], 0.0);
                    }
                }
                30 | 31 => {
                    // vhcurveto / hvcurveto: groups of 4, with an
                    // optional final fifth argument per group.
                    if self.stack.is_empty() {
                        return Err(self.err("alternating curveto needs arguments"));
                    }
                    let args = self.pop_n(self.stack.len())?;
                    let mut i = 0usize;
                    let mut vertical_first = op == 30;
                    while i < args.len() {
                        if args.len() - i < 4 {
                            return Err(self.err("alternating curveto argument count is invalid"));
                        }
                        let c = &args[i..i + 4];
                        let mut last_extra = 0.0;
                        let mut consumed = 4;
                        if args.len() - i == 5 {
                            last_extra = args[i + 4];
                            consumed = 5;
                        }
                        if vertical_first {
                            self.curve_to(0.0, c[0], c[1], c[2], c[3], last_extra);
                        } else {
                            self.curve_to(c[0], 0.0, c[1], c[2], last_extra, c[3]);
                        }
                        vertical_first = !vertical_first;
                        i += consumed;
                    }
                }
                12 => {
                    let Some(&esc) = bytes.get(pos) else {
                        return Err(self.err("truncated escaped charstring operator"));
                    };
                    pos += 1;
                    self.execute_escape(esc)?;
                }
                other => {
                    return Err(self.err(format!("unknown charstring operator {other}")));
                }
            }
        }
        Ok(false)
    }

    fn execute_escape(&mut self, esc: u8) -> Round8Result<()> {
        match esc {
            34 => {
                // hflex: dx1 dx2 dy2 dx3 dx4 dx5 dx6
                let a = self.pop_n(7)?;
                self.curve_to(a[0], 0.0, a[1], a[2], a[3], 0.0);
                self.curve_to(a[4], 0.0, a[5], -a[2], a[6], 0.0);
            }
            35 => {
                // flex: 12 deltas + flex depth (ignored)
                let a = self.pop_n(13)?;
                self.curve_to(a[0], a[1], a[2], a[3], a[4], a[5]);
                self.curve_to(a[6], a[7], a[8], a[9], a[10], a[11]);
            }
            36 => {
                // hflex1: dx1 dy1 dx2 dy2 dx3 dx4 dx5 dy5 dx6
                let a = self.pop_n(9)?;
                let dy_sum = a[1] + a[3] + a[7];
                self.curve_to(a[0], a[1], a[2], a[3], a[4], 0.0);
                self.curve_to(a[5], 0.0, a[6], a[7], a[8], -dy_sum);
            }
            37 => {
                // flex1: 11 deltas; the last delta completes
                // whichever axis moved more.
                let a = self.pop_n(11)?;
                let dx_total: f64 = [a[0], a[2], a[4], a[6], a[8]].iter().sum();
                let dy_total: f64 = [a[1], a[3], a[5], a[7], a[9]].iter().sum();
                self.curve_to(a[0], a[1], a[2], a[3], a[4], a[5]);
                if dx_total.abs() > dy_total.abs() {
                    self.curve_to(a[6], a[7], a[8], a[9], a[10], -dy_total);
                } else {
                    self.curve_to(a[6], a[7], a[8], a[9], -dx_total, a[10]);
                }
            }
            9 => {
                let v = self.pop()?;
                self.push(v.abs())?;
            }
            10 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(a + b)?;
            }
            11 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(a - b)?;
            }
            12 => {
                let b = self.pop()?;
                let a = self.pop()?;
                if b == 0.0 {
                    return Err(self.err("charstring division by zero"));
                }
                self.push(a / b)?;
            }
            14 => {
                let v = self.pop()?;
                self.push(-v)?;
            }
            15 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(if a == b { 1.0 } else { 0.0 })?;
            }
            18 => {
                self.pop()?;
            }
            20 => {
                let index = self.pop()?;
                let value = self.pop()?;
                let i = index as i64;
                if !(0..32).contains(&i) {
                    return Err(self.err("transient array index out of range"));
                }
                self.transient[i as usize] = value;
            }
            21 => {
                let index = self.pop()?;
                let i = index as i64;
                if !(0..32).contains(&i) {
                    return Err(self.err("transient array index out of range"));
                }
                self.push(self.transient[i as usize])?;
            }
            22 => {
                // ifelse: v1 v2 s1 s2 -> v1 if s1 <= s2 else v2
                let s2 = self.pop()?;
                let s1 = self.pop()?;
                let v2 = self.pop()?;
                let v1 = self.pop()?;
                self.push(if s1 <= s2 { v1 } else { v2 })?;
            }
            23 => {
                // random: deterministic xorshift in (0, 1].
                self.rng_state ^= self.rng_state << 13;
                self.rng_state ^= self.rng_state >> 7;
                self.rng_state ^= self.rng_state << 17;
                let unit = ((self.rng_state >> 11) as f64 + 1.0) / 9007199254740992.0;
                self.push(unit)?;
            }
            24 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(a * b)?;
            }
            26 => {
                let v = self.pop()?;
                if v < 0.0 {
                    return Err(self.err("charstring sqrt of a negative value"));
                }
                self.push(v.sqrt())?;
            }
            27 => {
                let v = *self.stack.last().ok_or_else(|| self.err("charstring stack underflow"))?;
                self.push(v)?;
            }
            28 => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(b)?;
                self.push(a)?;
            }
            29 => {
                let index = self.pop()?;
                let i = index as i64;
                if i < 0 || i as usize >= self.stack.len() {
                    return Err(self.err("charstring index out of range"));
                }
                let value = self.stack[self.stack.len() - 1 - i as usize];
                self.push(value)?;
            }
            30 => {
                // roll: n j roll
                let j = self.pop()? as i64;
                let n = self.pop()? as i64;
                if n < 0 || n as usize > self.stack.len() {
                    return Err(self.err("charstring roll count out of range"));
                }
                let n = n as usize;
                if n > 0 {
                    let shift = j.rem_euclid(n as i64) as usize;
                    let at = self.stack.len() - n;
                    self.stack[at..].rotate_right(shift);
                }
            }
            other => {
                return Err(self.err(format!("unsupported escaped charstring operator 12 {other}")));
            }
        }
        Ok(())
    }
}

/// Execute one Type 2 charstring against subroutine tables,
/// returning the glyph outline as a `CGPath` in glyph space
/// (y up, origin at the glyph origin), the advance width, and
/// the declared stems. Width handling follows the Type 2 rule:
/// an odd argument count on the first stack-clearing operator
/// means the first argument is the width difference from the
/// nominal width.
pub fn execute_charstring8(
    charstring: &[u8],
    local_subrs: &[Vec<u8>],
    global_subrs: &[Vec<u8>],
    default_width: f64,
    nominal_width: f64,
) -> Round8Result<GlyphExecution8> {
    let mut vm = CharstringVm8::new(local_subrs, global_subrs, nominal_width);
    let ended = vm.execute(charstring, 0)?;
    if !ended {
        return Err(Round8Error::InvalidFont(
            "charstring ended without endchar".to_string(),
        ));
    }
    Ok(GlyphExecution8 {
        width: vm.width.unwrap_or(default_width),
        path: vm.path,
        stems: vm.stems,
        operators: vm.operators,
        subr_calls: vm.subr_calls,
        hint_masks: vm.hint_masks,
    })
}

fn read_index8(bytes: &[u8], at: usize) -> Round8Result<(Vec<Vec<u8>>, usize)> {
    let bad = |m: &str| Round8Error::InvalidFont(m.to_string());
    let count_raw = bytes.get(at..at + 2).ok_or_else(|| bad("truncated CFF INDEX"))?;
    let count = u16::from_be_bytes(count_raw.try_into().unwrap()) as usize;
    if count == 0 {
        return Ok((Vec::new(), at + 2));
    }
    let off_size = *bytes.get(at + 2).ok_or_else(|| bad("truncated CFF INDEX"))? as usize;
    if !(1..=4).contains(&off_size) {
        return Err(bad("CFF INDEX offset size out of range"));
    }
    let offsets_at = at + 3;
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let from = offsets_at + i * off_size;
        let raw = bytes
            .get(from..from + off_size)
            .ok_or_else(|| bad("truncated CFF INDEX offsets"))?;
        let mut value = 0usize;
        for &b in raw {
            value = (value << 8) | b as usize;
        }
        offsets.push(value);
    }
    if offsets[0] != 1 {
        return Err(bad("CFF INDEX first offset must be 1"));
    }
    let data_at = offsets_at + (count + 1) * off_size;
    let mut objects = Vec::with_capacity(count);
    for i in 0..count {
        let (start, end) = (offsets[i], offsets[i + 1]);
        if end < start {
            return Err(bad("CFF INDEX offsets decrease"));
        }
        let object = bytes
            .get(data_at + start - 1..data_at + end - 1)
            .ok_or_else(|| bad("CFF INDEX object out of range"))?;
        objects.push(object.to_vec());
    }
    let total = offsets[count] - 1;
    Ok((objects, data_at + total))
}

fn parse_dict8(bytes: &[u8]) -> Round8Result<Vec<(u16, Vec<f64>)>> {
    let bad = |m: &str| Round8Error::InvalidFont(m.to_string());
    let mut entries = Vec::new();
    let mut operands: Vec<f64> = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let b = bytes[pos];
        match b {
            0..=21 => {
                let op = if b == 12 {
                    let esc = *bytes.get(pos + 1).ok_or_else(|| bad("truncated DICT operator"))?;
                    pos += 2;
                    1200 + esc as u16
                } else {
                    pos += 1;
                    b as u16
                };
                entries.push((op, std::mem::take(&mut operands)));
            }
            28 => {
                let raw = bytes.get(pos + 1..pos + 3).ok_or_else(|| bad("truncated DICT number"))?;
                operands.push(i16::from_be_bytes(raw.try_into().unwrap()) as f64);
                pos += 3;
            }
            29 => {
                let raw = bytes.get(pos + 1..pos + 5).ok_or_else(|| bad("truncated DICT number"))?;
                operands.push(i32::from_be_bytes(raw.try_into().unwrap()) as f64);
                pos += 5;
            }
            30 => {
                // Real number: nibbles until 0xF.
                pos += 1;
                let mut text = String::new();
                let mut done = false;
                while pos < bytes.len() && !done {
                    let byte = bytes[pos];
                    pos += 1;
                    for nibble in [byte >> 4, byte & 0x0f] {
                        match nibble {
                            0..=9 => text.push((b'0' + nibble) as char),
                            0xa => text.push('.'),
                            0xb => text.push('E'),
                            0xc => text.push_str("E-"),
                            0xe => text.push('-'),
                            0xf => {
                                done = true;
                                break;
                            }
                            _ => return Err(bad("bad nibble in DICT real number")),
                        }
                    }
                }
                if !done {
                    return Err(bad("unterminated DICT real number"));
                }
                operands.push(
                    text.parse::<f64>()
                        .map_err(|_| bad("bad DICT real number"))?,
                );
            }
            32..=246 => {
                operands.push(b as f64 - 139.0);
                pos += 1;
            }
            247..=250 => {
                let next = *bytes.get(pos + 1).ok_or_else(|| bad("truncated DICT number"))?;
                operands.push((b as f64 - 247.0) * 256.0 + next as f64 + 108.0);
                pos += 2;
            }
            251..=254 => {
                let next = *bytes.get(pos + 1).ok_or_else(|| bad("truncated DICT number"))?;
                operands.push(-((b as f64 - 251.0) * 256.0 + next as f64 + 108.0));
                pos += 2;
            }
            _ => return Err(bad("reserved byte in CFF DICT")),
        }
    }
    Ok(entries)
}

fn dict_value8(entries: &[(u16, Vec<f64>)], op: u16) -> Option<&Vec<f64>> {
    entries.iter().find(|(o, _)| *o == op).map(|(_, v)| v)
}

/// A parsed CFF font (non-CID): glyph charstrings, subroutine
/// tables, widths, and the charset's string ids.
#[derive(Debug, Clone, PartialEq)]
pub struct CffFont8 {
    pub name: String,
    pub glyph_sids: Vec<u16>,
    charstrings: Vec<Vec<u8>>,
    local_subrs: Vec<Vec<u8>>,
    global_subrs: Vec<Vec<u8>>,
    pub default_width: f64,
    pub nominal_width: f64,
}

impl CffFont8 {
    pub fn parse(bytes: &[u8]) -> Round8Result<Self> {
        let bad = |m: &str| Round8Error::InvalidFont(m.to_string());
        if bytes.len() < 4 {
            return Err(bad("CFF data too short"));
        }
        let major = bytes[0];
        if major != 1 {
            return Err(bad("only CFF major version 1 is supported"));
        }
        let header_size = bytes[2] as usize;
        if header_size < 4 || header_size > bytes.len() {
            return Err(bad("CFF header size out of range"));
        }
        let (names, after_names) = read_index8(bytes, header_size)?;
        let name = names
            .first()
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .unwrap_or_default();
        let (top_dicts, after_top) = read_index8(bytes, after_names)?;
        let top_raw = top_dicts.first().ok_or_else(|| bad("CFF has no Top DICT"))?;
        let top = parse_dict8(top_raw)?;
        if dict_value8(&top, 1236).is_some() || dict_value8(&top, 1237).is_some() {
            return Err(bad("CID-keyed CFF fonts are not supported"));
        }
        let (_strings, after_strings) = read_index8(bytes, after_top)?;
        let (global_subrs, _after_global) = read_index8(bytes, after_strings)?;
        let charstrings_offset = dict_value8(&top, 17)
            .and_then(|v| v.first().copied())
            .ok_or_else(|| bad("Top DICT has no CharStrings offset"))? as usize;
        let (charstrings, _after_cs) = read_index8(bytes, charstrings_offset)?;
        if charstrings.is_empty() {
            return Err(bad("CFF has no glyphs"));
        }
        // Charset.
        let charset_offset = dict_value8(&top, 15)
            .and_then(|v| v.first().copied())
            .unwrap_or(0.0) as usize;
        let glyph_count = charstrings.len();
        let mut glyph_sids = vec![0u16; glyph_count];
        match charset_offset {
            0 | 1 | 2 => {
                // Predefined charsets: glyph 0 is .notdef; the
                // rest follow the standard order, which this
                // model records as sequential SIDs.
                for (i, sid) in glyph_sids.iter_mut().enumerate().skip(1) {
                    *sid = i as u16;
                }
            }
            offset => {
                let format = *bytes.get(offset).ok_or_else(|| bad("charset out of range"))?;
                let mut pos = offset + 1;
                let mut glyph = 1usize;
                match format {
                    0 => {
                        while glyph < glyph_count {
                            let raw = bytes
                                .get(pos..pos + 2)
                                .ok_or_else(|| bad("truncated charset"))?;
                            glyph_sids[glyph] = u16::from_be_bytes(raw.try_into().unwrap());
                            pos += 2;
                            glyph += 1;
                        }
                    }
                    1 | 2 => {
                        while glyph < glyph_count {
                            let raw = bytes
                                .get(pos..pos + 2)
                                .ok_or_else(|| bad("truncated charset"))?;
                            let first = u16::from_be_bytes(raw.try_into().unwrap());
                            pos += 2;
                            let left = if format == 1 {
                                let v = *bytes.get(pos).ok_or_else(|| bad("truncated charset"))?;
                                pos += 1;
                                v as u16
                            } else {
                                let raw = bytes
                                    .get(pos..pos + 2)
                                    .ok_or_else(|| bad("truncated charset"))?;
                                pos += 2;
                                u16::from_be_bytes(raw.try_into().unwrap())
                            };
                            for k in 0..=left {
                                if glyph >= glyph_count {
                                    break;
                                }
                                glyph_sids[glyph] = first + k;
                                glyph += 1;
                            }
                        }
                    }
                    _ => return Err(bad("unknown charset format")),
                }
            }
        }
        // Private DICT and local subroutines.
        let mut default_width = 0.0;
        let mut nominal_width = 0.0;
        let mut local_subrs = Vec::new();
        if let Some(private) = dict_value8(&top, 18) {
            if private.len() != 2 {
                return Err(bad("Private DICT entry needs size and offset"));
            }
            let size = private[0] as usize;
            let offset = private[1] as usize;
            let private_bytes = bytes
                .get(offset..offset + size)
                .ok_or_else(|| bad("Private DICT out of range"))?;
            let private_dict = parse_dict8(private_bytes)?;
            if let Some(v) = dict_value8(&private_dict, 20).and_then(|v| v.first()) {
                default_width = *v;
            }
            if let Some(v) = dict_value8(&private_dict, 21).and_then(|v| v.first()) {
                nominal_width = *v;
            }
            if let Some(subrs_rel) = dict_value8(&private_dict, 19).and_then(|v| v.first()) {
                let (subrs, _) = read_index8(bytes, offset + *subrs_rel as usize)?;
                local_subrs = subrs;
            }
        }
        Ok(Self {
            name,
            glyph_sids,
            charstrings,
            local_subrs,
            global_subrs,
            default_width,
            nominal_width,
        })
    }

    pub fn glyph_count(&self) -> usize {
        self.charstrings.len()
    }

    pub fn local_subr_count(&self) -> usize {
        self.local_subrs.len()
    }

    pub fn global_subr_count(&self) -> usize {
        self.global_subrs.len()
    }

    /// Execute glyph `index`'s charstring.
    pub fn execute_glyph8(&self, index: usize) -> Round8Result<GlyphExecution8> {
        let charstring = self
            .charstrings
            .get(index)
            .ok_or_else(|| Round8Error::InvalidFont(format!("glyph index {index} out of range")))?;
        execute_charstring8(
            charstring,
            &self.local_subrs,
            &self.global_subrs,
            self.default_width,
            self.nominal_width,
        )
    }
}

// ---------- incremental PNG decoding ----------

fn crc32_8(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32_8(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

struct BitReader8<'a> {
    bytes: &'a [u8],
    pos: usize,
    bit: u32,
}

impl<'a> BitReader8<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0, bit: 0 }
    }

    fn read_bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        for i in 0..count {
            let byte = *self.bytes.get(self.pos)?;
            let bit = (byte >> self.bit) & 1;
            value |= (bit as u32) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Some(value)
    }

    fn align_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }
}

struct Huffman8 {
    // (code, length, symbol), codes stored bit-reversed for
    // LSB-first reading.
    entries: Vec<(u32, u32, u16)>,
    max_len: u32,
}

impl Huffman8 {
    fn new(lengths: &[u8]) -> Round8Result<Self> {
        let max_len = *lengths.iter().max().unwrap_or(&0) as u32;
        if max_len == 0 {
            return Ok(Self { entries: Vec::new(), max_len: 0 });
        }
        if max_len > 15 {
            return Err(Round8Error::InvalidImage("Huffman code length over 15".to_string()));
        }
        let mut bl_count = [0u32; 16];
        for &len in lengths {
            if len > 0 {
                bl_count[len as usize] += 1;
            }
        }
        // Over-subscription check (Kraft), allowing the single
        // one-code case DEFLATE permits.
        let mut left: i64 = 1;
        for len in 1..=15usize {
            left <<= 1;
            left -= bl_count[len] as i64;
            if left < 0 {
                return Err(Round8Error::InvalidImage("over-subscribed Huffman code".to_string()));
            }
        }
        let mut next_code = [0u32; 16];
        let mut code = 0u32;
        for len in 1..=15usize {
            code = (code + bl_count[len - 1]) << 1;
            next_code[len] = code;
        }
        let mut entries = Vec::new();
        for (symbol, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let canonical = next_code[len as usize];
                next_code[len as usize] += 1;
                let reversed = canonical.reverse_bits() >> (32 - len as u32);
                entries.push((reversed, len as u32, symbol as u16));
            }
        }
        Ok(Self { entries, max_len })
    }

    fn decode(&self, reader: &mut BitReader8) -> Option<u16> {
        let mut code = 0u32;
        for len in 1..=self.max_len {
            let bit = reader.read_bits(1)?;
            code |= bit << (len - 1);
            for &(entry_code, entry_len, symbol) in &self.entries {
                if entry_len == len && entry_code == code {
                    return Some(symbol);
                }
            }
        }
        None
    }
}

const LENGTH_BASE8: [u32; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LENGTH_EXTRA8: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE8: [u32; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA8: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Inflate as much of a DEFLATE stream as the available bytes
/// allow. Returns the output so far and whether the final
/// block completed. Running out of input mid-stream is not an
/// error; corrupt data is.
fn inflate_partial8(bytes: &[u8]) -> Round8Result<(Vec<u8>, bool)> {
    let bad = |m: &str| Round8Error::InvalidImage(m.to_string());
    let mut reader = BitReader8::new(bytes);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let Some(bfinal) = reader.read_bits(1) else {
            return Ok((out, false));
        };
        let Some(btype) = reader.read_bits(2) else {
            return Ok((out, false));
        };
        match btype {
            0 => {
                reader.align_byte();
                let Some(len_bytes) = bytes.get(reader.pos..reader.pos + 4) else {
                    return Ok((out, false));
                };
                let len = u16::from_le_bytes([len_bytes[0], len_bytes[1]]) as usize;
                let nlen = u16::from_le_bytes([len_bytes[2], len_bytes[3]]);
                if len as u16 != !nlen {
                    return Err(bad("stored DEFLATE block length check failed"));
                }
                reader.pos += 4;
                let take = len.min(bytes.len().saturating_sub(reader.pos));
                out.extend_from_slice(&bytes[reader.pos..reader.pos + take]);
                reader.pos += take;
                if take < len {
                    return Ok((out, false));
                }
            }
            1 | 2 => {
                let (lit, dist) = if btype == 1 {
                    let mut lit_lengths = [8u8; 288];
                    for (i, len) in lit_lengths.iter_mut().enumerate() {
                        *len = match i {
                            0..=143 => 8,
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    (Huffman8::new(&lit_lengths)?, Huffman8::new(&[5u8; 30])?)
                } else {
                    let Some(hlit) = reader.read_bits(5) else {
                        return Ok((out, false));
                    };
                    let Some(hdist) = reader.read_bits(5) else {
                        return Ok((out, false));
                    };
                    let Some(hclen) = reader.read_bits(4) else {
                        return Ok((out, false));
                    };
                    let order = [16usize, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut code_lengths = [0u8; 19];
                    for &slot in order.iter().take(hclen as usize + 4) {
                        let Some(v) = reader.read_bits(3) else {
                            return Ok((out, false));
                        };
                        code_lengths[slot] = v as u8;
                    }
                    let code_huffman = Huffman8::new(&code_lengths)?;
                    let total = hlit as usize + 257 + hdist as usize + 1;
                    let mut lengths: Vec<u8> = Vec::with_capacity(total);
                    while lengths.len() < total {
                        let Some(symbol) = code_huffman.decode(&mut reader) else {
                            return Ok((out, false));
                        };
                        match symbol {
                            0..=15 => lengths.push(symbol as u8),
                            16 => {
                                let Some(extra) = reader.read_bits(2) else {
                                    return Ok((out, false));
                                };
                                let prev = *lengths.last().ok_or_else(|| bad("repeat with no previous length"))?;
                                for _ in 0..(extra + 3) {
                                    lengths.push(prev);
                                }
                            }
                            17 => {
                                let Some(extra) = reader.read_bits(3) else {
                                    return Ok((out, false));
                                };
                                for _ in 0..(extra + 3) {
                                    lengths.push(0);
                                }
                            }
                            18 => {
                                let Some(extra) = reader.read_bits(7) else {
                                    return Ok((out, false));
                                };
                                for _ in 0..(extra + 11) {
                                    lengths.push(0);
                                }
                            }
                            _ => return Err(bad("bad code-length symbol")),
                        }
                    }
                    if lengths.len() != total {
                        return Err(bad("code lengths overrun the header"));
                    }
                    let split = hlit as usize + 257;
                    (
                        Huffman8::new(&lengths[..split])?,
                        Huffman8::new(&lengths[split..])?,
                    )
                };
                loop {
                    let Some(symbol) = lit.decode(&mut reader) else {
                        return Ok((out, false));
                    };
                    match symbol {
                        0..=255 => out.push(symbol as u8),
                        256 => break,
                        257..=285 => {
                            let idx = (symbol - 257) as usize;
                            let Some(extra) = reader.read_bits(LENGTH_EXTRA8[idx]) else {
                                return Ok((out, false));
                            };
                            let length = LENGTH_BASE8[idx] + extra;
                            let Some(dist_symbol) = dist.decode(&mut reader) else {
                                return Ok((out, false));
                            };
                            if dist_symbol > 29 {
                                return Err(bad("distance symbol out of range"));
                            }
                            let Some(dextra) = reader.read_bits(DIST_EXTRA8[dist_symbol as usize]) else {
                                return Ok((out, false));
                            };
                            let distance = (DIST_BASE8[dist_symbol as usize] + dextra) as usize;
                            if distance == 0 || distance > out.len() {
                                return Err(bad("DEFLATE distance reaches before the output"));
                            }
                            let start = out.len() - distance;
                            for i in 0..length as usize {
                                let byte = out[start + i];
                                out.push(byte);
                            }
                        }
                        _ => return Err(bad("literal/length symbol out of range")),
                    }
                }
            }
            _ => return Err(bad("reserved DEFLATE block type")),
        }
        if bfinal == 1 {
            return Ok((out, true));
        }
    }
}

fn paeth8(a: i32, b: i32, c: i32) -> u8 {
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// The state of an incremental PNG decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncrementalStatus8 {
    /// Waiting for the signature or IHDR.
    NeedHeader,
    /// Header known; rows are arriving.
    Decoding,
    /// IEND seen and every row decoded.
    Complete,
}

/// An incremental PNG source: feed encoded bytes in any
/// chunking; properties appear after IHDR, rows decode as
/// IDAT data inflates, and `partial_image` exposes the pixels
/// decoded so far (undecoded pixels stay transparent).
/// Supports color types 0/2/3/4/6 at bit depths 1/2/4/8/16,
/// all five filters, and Adam7 interlacing.
#[derive(Debug)]
pub struct IncrementalPng8 {
    buffer: Vec<u8>,
    signature_seen: bool,
    width: usize,
    height: usize,
    bit_depth: u8,
    color_type: u8,
    interlaced: bool,
    palette: Vec<[u8; 3]>,
    transparency: Vec<u8>,
    transparent_gray: Option<u16>,
    transparent_rgb: Option<[u16; 3]>,
    idat: Vec<u8>,
    ended: bool,
    pixels: Vec<u8>,
    rows_decoded: usize,
    rows_total: usize,
    inflated: Vec<u8>,
    inflate_complete: bool,
}

const PNG_SIGNATURE8: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const ADAM7_8: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

impl IncrementalPng8 {
    pub fn new() -> Self {
        Self {
            buffer: Vec::new(),
            signature_seen: false,
            width: 0,
            height: 0,
            bit_depth: 0,
            color_type: 0,
            interlaced: false,
            palette: Vec::new(),
            transparency: Vec::new(),
            transparent_gray: None,
            transparent_rgb: None,
            idat: Vec::new(),
            ended: false,
            pixels: Vec::new(),
            rows_decoded: 0,
            rows_total: 0,
            inflated: Vec::new(),
            inflate_complete: false,
        }
    }

    fn channels(&self) -> usize {
        match self.color_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 0,
        }
    }

    fn pass_dims(&self) -> Vec<(usize, usize, usize, usize, usize, usize)> {
        // (x0, y0, dx, dy, pass_width, pass_height)
        if !self.interlaced {
            return vec![(0, 0, 1, 1, self.width, self.height)];
        }
        let mut out = Vec::new();
        for (x0, y0, dx, dy) in ADAM7_8 {
            let pw = self.width.saturating_sub(x0).div_ceil(dx);
            let ph = self.height.saturating_sub(y0).div_ceil(dy);
            if pw > 0 && ph > 0 {
                out.push((x0, y0, dx, dy, pw, ph));
            }
        }
        out
    }

    fn row_bytes(&self, pass_width: usize) -> usize {
        (pass_width * self.channels() * self.bit_depth as usize).div_ceil(8)
    }

    pub fn properties(&self) -> Option<(usize, usize, u8, u8)> {
        if self.width == 0 {
            None
        } else {
            Some((self.width, self.height, self.bit_depth, self.color_type))
        }
    }

    pub fn rows_decoded(&self) -> usize {
        self.rows_decoded
    }

    pub fn rows_total(&self) -> usize {
        self.rows_total
    }

    pub fn is_complete(&self) -> bool {
        self.ended && self.inflate_complete && self.rows_decoded >= self.rows_total && self.rows_total > 0
    }

    pub fn status(&self) -> IncrementalStatus8 {
        if self.width == 0 {
            IncrementalStatus8::NeedHeader
        } else if self.is_complete() {
            IncrementalStatus8::Complete
        } else {
            IncrementalStatus8::Decoding
        }
    }

    /// The pixels decoded so far as an image; rows not yet
    /// decoded are transparent black. `None` before IHDR.
    pub fn partial_image(&self) -> Option<CGImage> {
        if self.width == 0 {
            return None;
        }
        CGImage::new(self.width, self.height, self.pixels.clone()).ok()
    }

    /// Feed more encoded bytes. Returns the decode status
    /// after this feed.
    pub fn feed(&mut self, bytes: &[u8]) -> Round8Result<IncrementalStatus8> {
        let bad = |m: &str| Round8Error::InvalidImage(m.to_string());
        if self.ended && !bytes.is_empty() {
            return Err(bad("data after IEND"));
        }
        self.buffer.extend_from_slice(bytes);
        if !self.signature_seen {
            if self.buffer.len() < 8 {
                return Ok(self.status());
            }
            if self.buffer[..8] != *PNG_SIGNATURE8 {
                return Err(bad("missing PNG signature"));
            }
            self.buffer.drain(..8);
            self.signature_seen = true;
        }
        loop {
            if self.buffer.len() < 8 {
                break;
            }
            let length = u32::from_be_bytes(self.buffer[0..4].try_into().unwrap()) as usize;
            if length > 0x7fff_ffff {
                return Err(bad("PNG chunk length out of range"));
            }
            if self.buffer.len() < 8 + length + 4 {
                break;
            }
            let chunk_type: [u8; 4] = self.buffer[4..8].try_into().unwrap();
            let data: Vec<u8> = self.buffer[8..8 + length].to_vec();
            let crc_stored = u32::from_be_bytes(
                self.buffer[8 + length..12 + length].try_into().unwrap(),
            );
            let mut crc_input = Vec::with_capacity(4 + length);
            crc_input.extend_from_slice(&chunk_type);
            crc_input.extend_from_slice(&data);
            if crc32_8(&crc_input) != crc_stored {
                return Err(bad("PNG chunk CRC mismatch"));
            }
            self.buffer.drain(..12 + length);
            self.handle_chunk(&chunk_type, &data)?;
        }
        self.decode_available()?;
        Ok(self.status())
    }

    fn handle_chunk(&mut self, chunk_type: &[u8; 4], data: &[u8]) -> Round8Result<()> {
        let bad = |m: &str| Round8Error::InvalidImage(m.to_string());
        match chunk_type {
            b"IHDR" => {
                if self.width != 0 {
                    return Err(bad("duplicate IHDR"));
                }
                if data.len() != 13 {
                    return Err(bad("IHDR must be 13 bytes"));
                }
                self.width = u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize;
                self.height = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
                self.bit_depth = data[8];
                self.color_type = data[9];
                if self.width == 0 || self.height == 0 {
                    return Err(bad("PNG dimensions must be positive"));
                }
                if data[10] != 0 || data[11] != 0 {
                    return Err(bad("unsupported PNG compression or filter method"));
                }
                self.interlaced = match data[12] {
                    0 => false,
                    1 => true,
                    _ => return Err(bad("unknown PNG interlace method")),
                };
                let valid_depth = match self.color_type {
                    0 => matches!(self.bit_depth, 1 | 2 | 4 | 8 | 16),
                    2 | 4 | 6 => matches!(self.bit_depth, 8 | 16),
                    3 => matches!(self.bit_depth, 1 | 2 | 4 | 8),
                    _ => false,
                };
                if !valid_depth {
                    return Err(bad("invalid PNG color type / bit depth combination"));
                }
                self.pixels = vec![0u8; self.width * self.height * 4];
                self.rows_total = self.pass_dims().iter().map(|p| p.5).sum();
            }
            b"PLTE" => {
                if data.len() % 3 != 0 {
                    return Err(bad("PLTE length must be a multiple of 3"));
                }
                self.palette = data
                    .chunks_exact(3)
                    .map(|c| [c[0], c[1], c[2]])
                    .collect();
            }
            b"tRNS" => match self.color_type {
                3 => self.transparency = data.to_vec(),
                0 => {
                    if data.len() >= 2 {
                        self.transparent_gray = Some(u16::from_be_bytes([data[0], data[1]]));
                    }
                }
                2 => {
                    if data.len() >= 6 {
                        self.transparent_rgb = Some([
                            u16::from_be_bytes([data[0], data[1]]),
                            u16::from_be_bytes([data[2], data[3]]),
                            u16::from_be_bytes([data[4], data[5]]),
                        ]);
                    }
                }
                _ => {}
            },
            b"IDAT" => {
                if self.width == 0 {
                    return Err(bad("IDAT before IHDR"));
                }
                if self.color_type == 3 && self.palette.is_empty() {
                    return Err(bad("palette image without PLTE"));
                }
                self.idat.extend_from_slice(data);
            }
            b"IEND" => {
                self.ended = true;
            }
            other => {
                // Unknown critical chunks (uppercase first
                // letter) are an error; ancillary ones skip.
                if other[0].is_ascii_uppercase() {
                    return Err(bad("unknown critical PNG chunk"));
                }
            }
        }
        Ok(())
    }

    fn decode_available(&mut self) -> Round8Result<()> {
        let bad = |m: &str| Round8Error::InvalidImage(m.to_string());
        if self.width == 0 || self.idat.len() < 2 {
            return Ok(());
        }
        let cmf = self.idat[0];
        let flg = self.idat[1];
        if cmf & 0x0f != 8 || ((cmf as u32) << 8 | flg as u32) % 31 != 0 {
            return Err(bad("bad zlib header in IDAT"));
        }
        if flg & 0x20 != 0 {
            return Err(bad("zlib preset dictionaries are not supported"));
        }
        let (inflated, complete) = inflate_partial8(&self.idat[2..])?;
        if complete && !self.inflate_complete {
            // Verify the Adler-32 trailer when the stream ends.
            // The deflate stream ends byte-aligned; the trailer
            // is the last four IDAT bytes once IEND is in, so
            // check it only at the end.
            if self.ended && self.idat.len() >= 6 {
                let trailer = u32::from_be_bytes(
                    self.idat[self.idat.len() - 4..].try_into().unwrap(),
                );
                if trailer != adler32_8(&inflated) {
                    return Err(bad("zlib Adler-32 mismatch"));
                }
            }
        }
        self.inflated = inflated;
        self.inflate_complete = complete;
        self.reconstruct_rows()
    }

    fn sample_at(&self, row: &[u8], index: usize) -> u32 {
        match self.bit_depth {
            8 => row[index] as u32,
            16 => ((row[index * 2] as u32) << 8) | row[index * 2 + 1] as u32,
            depth => {
                let bits = index * depth as usize;
                let byte = row[bits / 8];
                let shift = 8 - depth as usize - (bits % 8);
                ((byte >> shift) & ((1u8 << depth) - 1)) as u32
            }
        }
    }

    fn to_byte(&self, sample: u32) -> u8 {
        match self.bit_depth {
            8 => sample as u8,
            16 => (sample >> 8) as u8,
            depth => {
                let max = (1u32 << depth) - 1;
                (sample * 255 / max) as u8
            }
        }
    }

    fn reconstruct_rows(&mut self) -> Round8Result<()> {
        let bad = |m: &str| Round8Error::InvalidImage(m.to_string());
        let passes = self.pass_dims();
        let channels = self.channels();
        let filter_bpp = (channels * self.bit_depth as usize).div_ceil(8).max(1);
        let mut offset = 0usize;
        let mut rows_done = 0usize;
        for (x0, y0, dx, dy, pass_width, pass_height) in passes {
            let row_len = self.row_bytes(pass_width);
            let mut previous: Vec<u8> = vec![0u8; row_len];
            for row_index in 0..pass_height {
                if offset + 1 + row_len > self.inflated.len() {
                    self.rows_decoded = rows_done;
                    return Ok(());
                }
                let filter = self.inflated[offset];
                let raw = &self.inflated[offset + 1..offset + 1 + row_len];
                let mut row = vec![0u8; row_len];
                for i in 0..row_len {
                    let left = if i >= filter_bpp { row[i - filter_bpp] as i32 } else { 0 };
                    let up = previous[i] as i32;
                    let up_left = if i >= filter_bpp { previous[i - filter_bpp] as i32 } else { 0 };
                    let value = raw[i] as i32;
                    row[i] = match filter {
                        0 => value as u8,
                        1 => (value + left) as u8,
                        2 => (value + up) as u8,
                        3 => (value + (left + up) / 2) as u8,
                        4 => (value + paeth8(left, up, up_left) as i32) as u8,
                        _ => return Err(bad("unknown PNG filter type")),
                    };
                }
                // Expand samples to RGBA pixels.
                for px in 0..pass_width {
                    let rgba = match self.color_type {
                        0 => {
                            let sample = self.sample_at(&row, px);
                            let gray = self.to_byte(sample);
                            let alpha = if self.transparent_gray == Some(sample as u16) {
                                0
                            } else {
                                255
                            };
                            [gray, gray, gray, alpha]
                        }
                        2 => {
                            let r = self.sample_at(&row, px * 3);
                            let g = self.sample_at(&row, px * 3 + 1);
                            let b = self.sample_at(&row, px * 3 + 2);
                            let alpha = if self.transparent_rgb
                                == Some([r as u16, g as u16, b as u16])
                            {
                                0
                            } else {
                                255
                            };
                            [self.to_byte(r), self.to_byte(g), self.to_byte(b), alpha]
                        }
                        3 => {
                            let index = self.sample_at(&row, px) as usize;
                            let rgb = self
                                .palette
                                .get(index)
                                .ok_or_else(|| bad("palette index out of range"))?;
                            let alpha = self.transparency.get(index).copied().unwrap_or(255);
                            [rgb[0], rgb[1], rgb[2], alpha]
                        }
                        4 => {
                            let gray = self.to_byte(self.sample_at(&row, px * 2));
                            let alpha = self.to_byte(self.sample_at(&row, px * 2 + 1));
                            [gray, gray, gray, alpha]
                        }
                        6 => [
                            self.to_byte(self.sample_at(&row, px * 4)),
                            self.to_byte(self.sample_at(&row, px * 4 + 1)),
                            self.to_byte(self.sample_at(&row, px * 4 + 2)),
                            self.to_byte(self.sample_at(&row, px * 4 + 3)),
                        ],
                        _ => return Err(bad("unsupported PNG color type")),
                    };
                    let x = x0 + px * dx;
                    let y = y0 + row_index * dy;
                    let at = (y * self.width + x) * 4;
                    self.pixels[at..at + 4].copy_from_slice(&rgba);
                }
                previous = row;
                offset += 1 + row_len;
                rows_done += 1;
            }
        }
        self.rows_decoded = rows_done;
        Ok(())
    }

    /// Declare the stream finished: requires IEND, a complete
    /// inflate, and every row decoded.
    pub fn finish(&mut self) -> Round8Result<CGImage> {
        let bad = |m: &str| Round8Error::InvalidImage(m.to_string());
        if !self.ended {
            return Err(bad("PNG stream ended without IEND"));
        }
        self.decode_available()?;
        if !self.inflate_complete {
            return Err(bad("PNG image data is truncated"));
        }
        if self.rows_decoded < self.rows_total {
            return Err(bad("PNG rows are incomplete"));
        }
        self.partial_image()
            .ok_or_else(|| bad("PNG has no image"))
    }
}

impl Default for IncrementalPng8 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------- pattern tiling with phase wrapping ----------

/// One tile stamp in a pattern fill: where the tile lands,
/// the source sub-rectangle that shows, and whether the tile
/// started before the fill rect (its phase wrapped into view).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatternStamp8 {
    pub origin_x: f32,
    pub origin_y: f32,
    pub source_rect: CGRect,
    pub dest_rect: CGRect,
    pub wrapped: bool,
}

/// Statistics from a pattern fill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PatternFillStats8 {
    pub stamps: usize,
    pub wrapped_stamps: usize,
    pub painted_pixels: usize,
    pub gap_pixels: usize,
}

/// A pattern tiler: a tile image repeated every `step_x` /
/// `step_y` points from a phase origin. The phase wraps:
/// any finite phase canonicalizes into `[0, step)` per axis,
/// so a phase of -3 with a step of 8 stamps exactly like a
/// phase of 5. A step larger than the tile leaves gaps; a
/// step smaller overlaps, with later stamps winning.
#[derive(Debug, Clone)]
pub struct PatternTiler8 {
    tile: CGImage,
    pub step_x: f32,
    pub step_y: f32,
    pub phase_x: f32,
    pub phase_y: f32,
}

impl PatternTiler8 {
    pub fn new(tile: CGImage, step_x: f32, step_y: f32, phase_x: f32, phase_y: f32) -> Round8Result<Self> {
        let bad = |m: &str| Round8Error::InvalidPattern(m.to_string());
        if tile.width == 0 || tile.height == 0 {
            return Err(bad("pattern tile must not be empty"));
        }
        if !(step_x > 0.0) || !(step_y > 0.0) || !step_x.is_finite() || !step_y.is_finite() {
            return Err(bad("pattern step must be positive and finite"));
        }
        if !phase_x.is_finite() || !phase_y.is_finite() {
            return Err(bad("pattern phase must be finite"));
        }
        Ok(Self {
            tile,
            step_x,
            step_y,
            phase_x,
            phase_y,
        })
    }

    /// A tiler with step equal to the tile size and phase 0.
    pub fn from_tile(tile: CGImage) -> Self {
        let (w, h) = (tile.width as f32, tile.height as f32);
        Self {
            tile,
            step_x: w,
            step_y: h,
            phase_x: 0.0,
            phase_y: 0.0,
        }
    }

    /// The phase wrapped into `[0, step)` on each axis.
    pub fn canonical_phase8(&self) -> (f32, f32) {
        (
            self.phase_x.rem_euclid(self.step_x),
            self.phase_y.rem_euclid(self.step_y),
        )
    }

    fn axis_stamps(&self, min: f32, max: f32, phase: f32, step: f32, tile_len: f32) -> Vec<(f32, bool)> {
        // Tile origins are phase + k*step. The first stamp is
        // the last origin at or before `min` that still
        // overlaps; stamps run while origin < max.
        let canonical = phase.rem_euclid(step);
        let mut origin = canonical;
        // Move origin to the greatest value <= min with the
        // same residue, then step back while it overlaps.
        if origin > min {
            let steps = ((origin - min) / step).ceil();
            origin -= steps * step;
        } else if origin + step <= min {
            let steps = ((min - origin) / step).floor();
            origin += steps * step;
        }
        while origin + tile_len <= min {
            origin += step;
        }
        let mut out = Vec::new();
        let mut current = origin;
        while current < max {
            out.push((current, current < min));
            current += step;
        }
        out
    }

    /// The stamp plan for filling `rect`: every tile whose
    /// extent intersects the rect, with source and destination
    /// rectangles clipped to the intersection. Coordinates are
    /// in the same space as `rect` (pattern space has its
    /// origin at the phase).
    pub fn stamp_plan8(&self, rect: CGRect) -> Vec<PatternStamp8> {
        let xs = self.axis_stamps(rect.x(), rect.max_x(), self.phase_x, self.step_x, self.tile.width as f32);
        let ys = self.axis_stamps(rect.y(), rect.max_y(), self.phase_y, self.step_y, self.tile.height as f32);
        let mut out = Vec::new();
        for (oy, wrapped_y) in &ys {
            for (ox, wrapped_x) in &xs {
                let dest_x = ox.max(rect.x());
                let dest_y = oy.max(rect.y());
                let dest_r = (ox + self.tile.width as f32).min(rect.max_x());
                let dest_b = (oy + self.tile.height as f32).min(rect.max_y());
                if dest_r <= dest_x || dest_b <= dest_y {
                    continue;
                }
                out.push(PatternStamp8 {
                    origin_x: *ox,
                    origin_y: *oy,
                    source_rect: CGRect::new(
                        dest_x - ox,
                        dest_y - oy,
                        dest_r - dest_x,
                        dest_b - dest_y,
                    ),
                    dest_rect: CGRect::new(dest_x, dest_y, dest_r - dest_x, dest_b - dest_y),
                    wrapped: *wrapped_x || *wrapped_y,
                });
            }
        }
        out
    }

    /// Sample the pattern at a point (pixel-center sampling:
    /// the point's position inside its step cell selects the
    /// tile pixel; outside the tile extent is a gap).
    pub fn sample8(&self, x: f32, y: f32) -> Option<[u8; 4]> {
        let local_x = (x - self.phase_x).rem_euclid(self.step_x);
        let local_y = (y - self.phase_y).rem_euclid(self.step_y);
        if local_x >= self.tile.width as f32 || local_y >= self.tile.height as f32 {
            return None;
        }
        self.tile.pixel(local_x as usize, local_y as usize)
    }

    /// Fill a `width` x `height` image with the pattern,
    /// sampling at pixel centers. Gap pixels stay transparent.
    pub fn fill_image8(&self, width: usize, height: usize) -> Round8Result<(CGImage, PatternFillStats8)> {
        if width == 0 || height == 0 {
            return Err(Round8Error::InvalidPattern(
                "fill size must be positive".to_string(),
            ));
        }
        let mut pixels = vec![0u8; width * height * 4];
        let mut stats = PatternFillStats8::default();
        for y in 0..height {
            for x in 0..width {
                match self.sample8(x as f32 + 0.5, y as f32 + 0.5) {
                    Some(px) => {
                        let at = (y * width + x) * 4;
                        pixels[at..at + 4].copy_from_slice(&px);
                        stats.painted_pixels += 1;
                    }
                    None => stats.gap_pixels += 1,
                }
            }
        }
        let plan = self.stamp_plan8(CGRect::new(0.0, 0.0, width as f32, height as f32));
        stats.stamps = plan.len();
        stats.wrapped_stamps = plan.iter().filter(|s| s.wrapped).count();
        let image = CGImage::new(width, height, pixels)
            .map_err(|e| Round8Error::InvalidPattern(format!("{e}")))?;
        Ok((image, stats))
    }

    pub fn tile(&self) -> &CGImage {
        &self.tile
    }
}

// Keep CGPathElement referenced for path assertions in tests.
#[allow(dead_code)]
fn path_element_kinds8(path: &CGPath) -> Vec<&'static str> {
    path.elements()
        .iter()
        .map(|e| match e {
            CGPathElement::MoveTo(_) => "move",
            CGPathElement::LineTo(_) => "line",
            CGPathElement::QuadCurveTo(..) => "quad",
            CGPathElement::CurveTo(..) => "curve",
            CGPathElement::ClosePath => "close",
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CGColor, CGContext};

    // ----- PDF content streams -----

    #[test]
    fn valid_stream_with_21_operators() {
        let stream = b"q 1 0 0 1 10 20 cm /GS0 gs 1 0 0 rg 0 0 100 50 re W n \
            10 10 m 90 10 l 90 40 l h f BT /F1 12 Tf 10 20 Td (Hi) Tj \
            [(A) -10 (B)] TJ ET /Im1 Do /Sh1 sh Q";
        let parsed = parse_pdf_content_stream8(stream).unwrap();
        assert_eq!(parsed.operations.len(), 21);
        assert_eq!(parsed.stats.operations, 21);
        assert_eq!(parsed.stats.painting_ops, 2);
        assert_eq!(parsed.stats.text_show_ops, 2);
        assert_eq!(parsed.stats.xobject_ops, 1);
        assert_eq!(parsed.stats.shading_ops, 1);
        assert_eq!(parsed.stats.path_segments, 7);
        assert_eq!(parsed.stats.max_graphics_depth, 1);
        assert_eq!(parsed.operations[0].operator, "q");
        assert_eq!(parsed.operations[20].operator, "Q");
    }

    #[test]
    fn operand_and_range_validation() {
        // rg needs three components.
        let err = parse_pdf_content_stream8(b"1 0 rg").unwrap_err();
        assert!(matches!(err, Round8Error::InvalidPdf { operator: Some(ref o), .. } if o == "rg"));
        // Gray out of range.
        assert!(parse_pdf_content_stream8(b"2 g").is_err());
        // Negative line width.
        assert!(parse_pdf_content_stream8(b"-1 w").is_err());
        // Dash array with a negative entry.
        assert!(parse_pdf_content_stream8(b"[3 -1] 0 d").is_err());
        // Unknown operator.
        assert!(parse_pdf_content_stream8(b"1 2 frobnicate").is_err());
        // Operands without an operator.
        assert!(parse_pdf_content_stream8(b"1 2").is_err());
    }

    #[test]
    fn graphics_state_discipline() {
        assert!(parse_pdf_content_stream8(b"Q").is_err());
        assert!(parse_pdf_content_stream8(b"q").is_err());
        assert!(parse_pdf_content_stream8(b"q q Q Q").is_ok());
        // Text showing outside BT.
        assert!(parse_pdf_content_stream8(b"(x) Tj").is_err());
        assert!(parse_pdf_content_stream8(b"BT (x) Tj").is_err());
        // Clipping must be followed by painting.
        assert!(parse_pdf_content_stream8(b"0 0 m W 1 0 0 rg n").is_err());
        assert!(parse_pdf_content_stream8(b"0 0 10 10 re W n").is_ok());
        // Painting without a path.
        assert!(parse_pdf_content_stream8(b"f").is_err());
        // Marked content nesting.
        assert!(parse_pdf_content_stream8(b"/Span BMC EMC").is_ok());
        assert!(parse_pdf_content_stream8(b"EMC").is_err());
        assert!(parse_pdf_content_stream8(b"/Span BMC").is_err());
    }

    #[test]
    fn strings_names_dicts_and_refs_lex() {
        let stream = b"BT /F1 12 Tf (a\\(b\\)\\\\n) Tj <4869> Tj ET";
        let parsed = parse_pdf_content_stream8(stream).unwrap();
        assert_eq!(parsed.stats.text_show_ops, 2);
        assert_eq!(
            parsed.operations[2].operands[0],
            PdfObject8::String(b"a(b)\\n".to_vec())
        );
        assert_eq!(
            parsed.operations[3].operands[0],
            PdfObject8::HexString(b"Hi".to_vec())
        );
        // Name # escape and a marked-content dictionary.
        let parsed = parse_pdf_content_stream8(b"/A#20B gs /Span << /Lang (en) >> BDC EMC").unwrap();
        assert_eq!(parsed.operations[0].operands[0], PdfObject8::Name("A B".to_string()));
        assert_eq!(parsed.stats.marked_content_ops, 2);
        // Indirect reference inside an inline-image dictionary.
        let parsed = parse_pdf_content_stream8(b"BI /X 1 0 R ID \x01\x02 EI").unwrap();
        match &parsed.operations[0].operands[0] {
            PdfObject8::Dict(entries) => {
                assert_eq!(entries[0].1, PdfObject8::Ref(1, 0));
            }
            other => panic!("expected dict, got {other:?}"),
        }
    }

    #[test]
    fn inline_image_data_is_measured() {
        let parsed = parse_pdf_content_stream8(b"BI /W 1 /H 1 /CS /RGB /BPC 8 ID \x00\x00\x00 EI").unwrap();
        assert_eq!(parsed.stats.inline_images, 1);
        assert_eq!(parsed.stats.inline_image_bytes, 3);
        // No EI terminator.
        assert!(parse_pdf_content_stream8(b"BI /W 1 ID \x00\x00").is_err());
        // EI outside an inline image.
        assert!(parse_pdf_content_stream8(b"EI").is_err());
    }

    // ----- charstrings -----

    fn num8(v: i32) -> Vec<u8> {
        match v {
            -107..=107 => vec![(v + 139) as u8],
            108..=1131 => {
                let x = v - 108;
                vec![247 + (x / 256) as u8, (x % 256) as u8]
            }
            -1131..=-108 => {
                let x = -v - 108;
                vec![251 + (x / 256) as u8, (x % 256) as u8]
            }
            _ => {
                let mut out = vec![28];
                out.extend_from_slice(&(v as i16).to_be_bytes());
                out
            }
        }
    }

    fn cs8(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn charstring_square_with_width() {
        // 10 100 hmoveto, three rlineto segments, endchar.
        let mut bytes = Vec::new();
        bytes.extend(num8(10));
        bytes.extend(num8(100));
        bytes.push(22);
        for (dx, dy) in [(0, 200), (200, 0), (0, -200)] {
            bytes.extend(num8(dx));
            bytes.extend(num8(dy));
        }
        bytes.push(5);
        bytes.push(14);
        let glyph = execute_charstring8(&bytes, &[], &[], 1000.0, 500.0).unwrap();
        assert_eq!(glyph.width, 510.0);
        assert_eq!(path_element_kinds8(&glyph.path), ["move", "line", "line", "line", "close"]);
        let bounds = glyph.path.bounds().unwrap();
        assert_eq!((bounds.x(), bounds.y(), bounds.width(), bounds.height()), (100.0, 0.0, 200.0, 200.0));
    }

    #[test]
    fn charstring_subroutines_stems_and_flex() {
        // Local subr 0: rlineto 50 0, return.
        let subr = cs8(&[&num8(50), &num8(0), &[5, 11]]);
        // hstem with two stems, hintmask, hmoveto, callsubr,
        // hflex, endchar.
        let mut bytes = Vec::new();
        for v in [0, 10, 5, 10] {
            bytes.extend(num8(v));
        }
        bytes.push(1); // hstem
        bytes.push(19); // hintmask
        bytes.push(0b1100_0000);
        bytes.extend(num8(0));
        bytes.push(22); // hmoveto 0
        bytes.extend(num8(-107)); // subr 0 with bias 107
        bytes.push(10); // callsubr
        for v in [10, 20, 5, 10, 10, 20, 10] {
            bytes.extend(num8(v));
        }
        bytes.extend([12, 34]); // hflex
        bytes.push(14);
        let glyph = execute_charstring8(&bytes, &[subr], &[], 1000.0, 500.0).unwrap();
        assert_eq!(glyph.width, 1000.0);
        assert_eq!(glyph.stems.len(), 2);
        assert_eq!(glyph.stems[0], Stem8 { horizontal: true, position: 0.0, width: 10.0 });
        assert_eq!(glyph.stems[1], Stem8 { horizontal: true, position: 15.0, width: 10.0 });
        assert_eq!(glyph.hint_masks, 1);
        assert_eq!(glyph.subr_calls, 1);
        // End point: subr moved +50 x, hflex +80 x, y back to 0.
        let bounds = glyph.path.bounds().unwrap();
        assert_eq!(bounds.max_x(), 130.0);
        assert_eq!(bounds.y(), 0.0);
    }

    #[test]
    fn charstring_arithmetic_and_errors() {
        // 3 4 add -> hmoveto 7, endchar.
        let bytes = cs8(&[&num8(3), &num8(4), &[12, 10], &[22], &[14]]);
        let glyph = execute_charstring8(&bytes, &[], &[], 1000.0, 500.0).unwrap();
        assert_eq!(glyph.path.bounds().unwrap().x(), 7.0);
        // rlineto with an odd argument count.
        let bad = cs8(&[&num8(5), &[5], &[14]]);
        assert!(execute_charstring8(&bad, &[], &[], 0.0, 0.0).is_err());
        // Subroutine index out of range (0 + bias 107).
        let bad = cs8(&[&num8(0), &[10], &[14]]);
        assert!(execute_charstring8(&bad, &[], &[], 0.0, 0.0).is_err());
        // No endchar.
        let bad = cs8(&[&num8(0), &[22]]);
        assert!(execute_charstring8(&bad, &[], &[], 0.0, 0.0).is_err());
        // Division by zero.
        let bad = cs8(&[&num8(1), &num8(0), &[12, 12], &[14]]);
        assert!(execute_charstring8(&bad, &[], &[], 0.0, 0.0).is_err());
    }

    fn index8(objects: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(objects.len() as u16).to_be_bytes());
        if objects.is_empty() {
            return out;
        }
        out.push(1);
        let mut offset = 1u8;
        for object in objects {
            out.push(offset);
            offset += object.len() as u8;
        }
        out.push(offset);
        for object in objects {
            out.extend_from_slice(object);
        }
        out
    }

    fn dict_int8(value: i32) -> Vec<u8> {
        let mut out = vec![29];
        out.extend_from_slice(&value.to_be_bytes());
        out
    }

    #[test]
    fn cff_font_parses_and_executes() {
        // Glyph 1: width 20 + nominal 500, hmoveto 100, square,
        // callsubr (local subr 0: rlineto 50 0), endchar.
        let mut glyph1 = Vec::new();
        glyph1.extend(num8(20));
        glyph1.extend(num8(100));
        glyph1.push(22);
        for (dx, dy) in [(0, 200), (200, 0), (0, -200)] {
            glyph1.extend(num8(dx));
            glyph1.extend(num8(dy));
        }
        glyph1.push(5);
        glyph1.extend(num8(-107));
        glyph1.push(10);
        glyph1.push(14);
        let subr0 = cs8(&[&num8(50), &num8(0), &[5, 11]]);
        let notdef = vec![14u8];

        // Layout with fixed-size (i32) DICT operands so offsets
        // are computable before assembly.
        let header = [1u8, 0, 4, 1];
        let name_index = index8(&[b"Test"]);
        // Top DICT: CharStrings(17), charset(15), Private(18).
        let top_len = 6 + 6 + 11;
        let top_index_len = 2 + 1 + 2 + top_len;
        let after_top = 4 + name_index.len() + top_index_len;
        let after_strings = after_top + 2; // empty String INDEX
        let charstrings_at = after_strings + 2; // empty Global Subr INDEX
        let charstrings_index = index8(&[&notdef, &glyph1]);
        let charset_at = charstrings_at + charstrings_index.len();
        let charset = [0u8, 0, 42]; // format 0, SID 42
        let private_at = charset_at + charset.len();
        // Private: defaultWidthX(20)=1000, nominalWidthX(21)=500,
        // Subrs(19)=18 (relative).
        let mut private = Vec::new();
        private.extend(dict_int8(1000));
        private.push(20);
        private.extend(dict_int8(500));
        private.push(21);
        private.extend(dict_int8(18));
        private.push(19);
        let subrs_index = index8(&[&subr0]);

        let mut top = Vec::new();
        top.extend(dict_int8(charstrings_at as i32));
        top.push(17);
        top.extend(dict_int8(charset_at as i32));
        top.push(15);
        top.extend(dict_int8(private.len() as i32));
        top.extend(dict_int8(private_at as i32));
        top.push(18);
        assert_eq!(top.len(), top_len);

        let mut font = Vec::new();
        font.extend_from_slice(&header);
        font.extend_from_slice(&name_index);
        font.extend_from_slice(&index8(&[&top]));
        font.extend_from_slice(&index8(&[]));
        font.extend_from_slice(&index8(&[]));
        assert_eq!(font.len(), charstrings_at);
        font.extend_from_slice(&charstrings_index);
        font.extend_from_slice(&charset);
        font.extend_from_slice(&private);
        font.extend_from_slice(&subrs_index);

        let parsed = CffFont8::parse(&font).unwrap();
        assert_eq!(parsed.name, "Test");
        assert_eq!(parsed.glyph_count(), 2);
        assert_eq!(parsed.glyph_sids, vec![0, 42]);
        assert_eq!(parsed.local_subr_count(), 1);
        assert_eq!(parsed.default_width, 1000.0);
        assert_eq!(parsed.nominal_width, 500.0);
        let glyph = parsed.execute_glyph8(1).unwrap();
        assert_eq!(glyph.width, 520.0);
        assert_eq!(glyph.subr_calls, 1);
        assert_eq!(glyph.path.bounds().unwrap().max_x(), 350.0);
        assert!(parsed.execute_glyph8(2).is_err());
        assert!(CffFont8::parse(b"\x02\x00\x04\x01").is_err());
    }

    // ----- incremental PNG -----

    fn chunk8(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc_input = Vec::new();
        crc_input.extend_from_slice(kind);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32_8(&crc_input).to_be_bytes());
        out
    }

    fn ihdr8(width: u32, height: u32, depth: u8, color: u8, interlace: u8) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&[depth, color, 0, 0, interlace]);
        chunk8(b"IHDR", &data)
    }

    fn zlib_stored8(raw: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01, 0x01];
        out.extend_from_slice(&(raw.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
        out.extend_from_slice(raw);
        out.extend_from_slice(&adler32_8(raw).to_be_bytes());
        out
    }

    fn png8(width: u32, height: u32, depth: u8, color: u8, interlace: u8, extra: &[u8], raw: &[u8]) -> Vec<u8> {
        let mut out = PNG_SIGNATURE8.to_vec();
        out.extend(ihdr8(width, height, depth, color, interlace));
        out.extend_from_slice(extra);
        out.extend(chunk8(b"IDAT", &zlib_stored8(raw)));
        out.extend(chunk8(b"IEND", &[]));
        out
    }

    #[test]
    fn png_feeds_in_small_chunks_to_completion() {
        let mut ctx = CGContext::new(4, 2).unwrap();
        ctx.set_fill_color(CGColor::red());
        ctx.fill_rect(CGRect::new(0.0, 0.0, 2.0, 2.0));
        ctx.set_fill_color(CGColor::blue());
        ctx.fill_rect(CGRect::new(2.0, 0.0, 2.0, 2.0));
        let png = ctx.to_png_bytes();
        let mut decoder = IncrementalPng8::new();
        assert_eq!(decoder.status(), IncrementalStatus8::NeedHeader);
        // Properties appear once the IHDR chunk is complete
        // (8 signature + 25 IHDR bytes).
        decoder.feed(&png[..33]).unwrap();
        assert_eq!(decoder.properties(), Some((4, 2, 8, 6)));
        for chunk in png[33..].chunks(7) {
            decoder.feed(chunk).unwrap();
        }
        assert_eq!(decoder.status(), IncrementalStatus8::Complete);
        assert_eq!(decoder.rows_decoded(), 2);
        let image = decoder.finish().unwrap();
        assert_eq!(image.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(image.pixel(3, 1), Some([0, 0, 255, 255]));
    }

    #[test]
    fn png_rows_arrive_before_the_stream_ends() {
        // 2x2 RGBA, filter 0 rows; the zlib stored block is
        // split across two IDAT chunks mid-row-data.
        let row0: [u8; 9] = [0, 255, 0, 0, 255, 0, 255, 0, 255];
        let row1: [u8; 9] = [0, 0, 0, 255, 255, 255, 255, 255, 255];
        let mut raw = Vec::new();
        raw.extend_from_slice(&row0);
        raw.extend_from_slice(&row1);
        let zlib = zlib_stored8(&raw);
        let split = 2 + 5 + 9; // header + stored header + row 0
        let mut png = PNG_SIGNATURE8.to_vec();
        png.extend(ihdr8(2, 2, 8, 6, 0));
        png.extend(chunk8(b"IDAT", &zlib[..split]));
        let mut decoder = IncrementalPng8::new();
        decoder.feed(&png).unwrap();
        assert_eq!(decoder.rows_decoded(), 1);
        assert_eq!(decoder.rows_total(), 2);
        let partial = decoder.partial_image().unwrap();
        assert_eq!(partial.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(partial.pixel(0, 1), Some([0, 0, 0, 0]));
        let mut rest = chunk8(b"IDAT", &zlib[split..]);
        rest.extend(chunk8(b"IEND", &[]));
        decoder.feed(&rest).unwrap();
        assert_eq!(decoder.rows_decoded(), 2);
        let image = decoder.finish().unwrap();
        assert_eq!(image.pixel(1, 1), Some([255, 255, 255, 255]));
    }

    #[test]
    fn png_filters_palette_and_paeth() {
        // Palette 2x1 with a Sub filter and tRNS alpha.
        let mut extra = chunk8(b"PLTE", &[255, 0, 0, 0, 255, 0]);
        extra.extend(chunk8(b"tRNS", &[128]));
        let png = png8(2, 1, 8, 3, 0, &extra, &[1, 0, 1]);
        let mut decoder = IncrementalPng8::new();
        decoder.feed(&png).unwrap();
        let image = decoder.finish().unwrap();
        assert_eq!(image.pixel(0, 0), Some([255, 0, 0, 128]));
        assert_eq!(image.pixel(1, 0), Some([0, 255, 0, 255]));

        // Paeth: row 1 diffs computed against the Paeth
        // predictor of the desired pixels.
        let raw = [
            0, 10, 20, 30, 40, 50, 60, // row 0, filter 0
            4, 5, 5, 5, 10, 10, 10, // row 1, filter 4
        ];
        let png = png8(2, 2, 8, 2, 0, &[], &raw);
        let mut decoder = IncrementalPng8::new();
        decoder.feed(&png).unwrap();
        let image = decoder.finish().unwrap();
        assert_eq!(image.pixel(0, 1), Some([15, 25, 35, 255]));
        assert_eq!(image.pixel(1, 1), Some([50, 60, 70, 255]));
    }

    #[test]
    fn png_adam7_interlace_reconstructs() {
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            [
                (x * 30) as u8,
                (y * 30) as u8,
                ((x + y) * 10) as u8,
                255,
            ]
        };
        let mut raw = Vec::new();
        for (x0, y0, dx, dy) in ADAM7_8 {
            let pw = 8usize.saturating_sub(x0).div_ceil(dx);
            let ph = 8usize.saturating_sub(y0).div_ceil(dy);
            for row in 0..ph {
                raw.push(0);
                for col in 0..pw {
                    raw.extend_from_slice(&pixel(x0 + col * dx, y0 + row * dy));
                }
            }
        }
        let png = png8(8, 8, 8, 6, 1, &[], &raw);
        let mut decoder = IncrementalPng8::new();
        decoder.feed(&png).unwrap();
        let image = decoder.finish().unwrap();
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(image.pixel(x, y), Some(pixel(x, y)));
            }
        }
    }

    #[test]
    fn png_corruption_and_truncation_are_errors() {
        let png = png8(1, 1, 8, 6, 0, &[], &[0, 9, 8, 7, 255]);
        // Flip a byte inside the IDAT data: CRC catches it.
        let mut corrupt = png.clone();
        let at = corrupt.len() - 16;
        corrupt[at] ^= 0xff;
        let mut decoder = IncrementalPng8::new();
        assert!(decoder.feed(&corrupt).is_err());
        // Truncated: no IEND.
        let mut decoder = IncrementalPng8::new();
        decoder.feed(&png[..png.len() - 12]).unwrap();
        assert!(decoder.finish().is_err());
        // Bad signature.
        let mut decoder = IncrementalPng8::new();
        assert!(decoder.feed(b"not a png at all").is_err());
    }

    // ----- pattern tiling -----

    fn checker8() -> CGImage {
        CGImage::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[test]
    fn pattern_phase_wraps_canonically() {
        let negative = PatternTiler8::new(checker8(), 8.0, 8.0, -3.0, -3.0).unwrap();
        assert_eq!(negative.canonical_phase8(), (5.0, 5.0));
        let positive = PatternTiler8::new(checker8(), 8.0, 8.0, 5.0, 5.0).unwrap();
        let (a, _) = negative.fill_image8(16, 16).unwrap();
        let (b, _) = positive.fill_image8(16, 16).unwrap();
        assert_eq!(a.pixels(), b.pixels());
        // Fractional phase shifts the sampling grid.
        let frac = PatternTiler8::new(checker8(), 2.0, 2.0, 0.5, 0.5).unwrap();
        assert_eq!(frac.sample8(0.5, 0.5), Some([255, 0, 0, 255]));
        assert_eq!(frac.sample8(0.4, 0.5), Some([0, 255, 0, 255]));
    }

    #[test]
    fn pattern_gaps_and_overlap() {
        // Step 4 with a 2x2 tile: half the plane is gaps.
        let gappy = PatternTiler8::new(checker8(), 4.0, 4.0, 0.0, 0.0).unwrap();
        assert_eq!(gappy.sample8(2.5, 0.5), None);
        let (_, stats) = gappy.fill_image8(4, 4).unwrap();
        assert_eq!(stats.painted_pixels, 4);
        assert_eq!(stats.gap_pixels, 12);
        // Step 1 with a 2x2 tile: the later stamp wins, so
        // x=1.5 samples tile pixel 0 of the stamp at x=1.
        let overlap = PatternTiler8::new(checker8(), 1.0, 2.0, 0.0, 0.0).unwrap();
        assert_eq!(overlap.sample8(1.5, 0.5), Some([255, 0, 0, 255]));
        assert!(PatternTiler8::new(checker8(), 0.0, 2.0, 0.0, 0.0).is_err());
        assert!(PatternTiler8::new(checker8(), 2.0, 2.0, f32::NAN, 0.0).is_err());
    }

    #[test]
    fn pattern_stamp_plan_clips_and_marks_wraps() {
        let tiler = PatternTiler8::from_tile(checker8());
        let plan = tiler.stamp_plan8(CGRect::new(1.0, 1.0, 4.0, 4.0));
        assert_eq!(plan.len(), 9);
        assert_eq!(plan.iter().filter(|s| s.wrapped).count(), 5);
        let first = plan[0];
        assert_eq!((first.origin_x, first.origin_y), (0.0, 0.0));
        assert!(first.wrapped);
        assert_eq!(first.source_rect, CGRect::new(1.0, 1.0, 1.0, 1.0));
        assert_eq!(first.dest_rect, CGRect::new(1.0, 1.0, 1.0, 1.0));
        let middle = plan[4];
        assert_eq!((middle.origin_x, middle.origin_y), (2.0, 2.0));
        assert!(!middle.wrapped);
        assert_eq!(middle.source_rect, CGRect::new(0.0, 0.0, 2.0, 2.0));
    }
}
