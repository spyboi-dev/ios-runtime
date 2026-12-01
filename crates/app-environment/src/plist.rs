//! Minimal XML plist parser and writer: dict, array, string,
//! integer, real, true, false, key. Enough for Info.plist files
//! and NSUserDefaults storage. `data` and `date` elements are
//! rejected rather than misread.

use std::fmt;

#[derive(Debug)]
pub enum PlistError {
    UnexpectedEof,
    UnexpectedTag(String),
    InvalidNumber(String),
    MismatchedClose { expected: String, found: String },
    TopLevelNotDict,
}

impl fmt::Display for PlistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof => write!(f, "unexpected end of plist"),
            Self::UnexpectedTag(t) => write!(f, "unexpected plist tag {t}"),
            Self::InvalidNumber(n) => write!(f, "invalid plist number {n}"),
            Self::MismatchedClose { expected, found } => {
                write!(f, "expected </{expected}>, found </{found}>")
            }
            Self::TopLevelNotDict => write!(f, "top-level plist value is not a dict"),
        }
    }
}

impl std::error::Error for PlistError {}

#[derive(Debug, Clone, PartialEq)]
pub enum PlistValue {
    String(String),
    Integer(i64),
    Real(f64),
    Bool(bool),
    Array(Vec<PlistValue>),
    Dict(Vec<(String, PlistValue)>),
}

impl PlistValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Integer(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_real(&self) -> Option<f64> {
        match self {
            Self::Real(r) => Some(*r),
            Self::Integer(i) => Some(*i as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn dict_get(&self, key: &str) -> Option<&PlistValue> {
        match self {
            Self::Dict(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input: input.as_bytes(), pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    /// Skips `<?xml ...?>` and `<!DOCTYPE ...>` declarations.
    fn skip_declarations(&mut self) {
        loop {
            self.skip_ws();
            if self.peek() != Some(b'<') {
                return;
            }
            let next = self.input.get(self.pos + 1).copied();
            if next == Some(b'?') || next == Some(b'!') {
                while let Some(c) = self.peek() {
                    self.pos += 1;
                    if c == b'>' {
                        break;
                    }
                }
            } else {
                return;
            }
        }
    }

    /// Reads `<name>`, `<name/>`, or `</name>`. Returns
    /// (name, is_close, is_self_closing).
    fn read_tag(&mut self) -> Result<(String, bool, bool), PlistError> {
        if self.peek() != Some(b'<') {
            return Err(PlistError::UnexpectedEof);
        }
        self.pos += 1;
        let is_close = self.peek() == Some(b'/');
        if is_close {
            self.pos += 1;
        }
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c == b'>' || c == b'/' || c == b' ' || c == b'\t' || c == b'\n' {
                break;
            }
            self.pos += 1;
        }
        let name = String::from_utf8_lossy(&self.input[start..self.pos]).to_string();
        if name.is_empty() {
            return Err(PlistError::UnexpectedTag(name));
        }
        // Skip attributes, if any, up to `>` or `/>`.
        let mut self_closing = false;
        while let Some(c) = self.peek() {
            if c == b'>' {
                self.pos += 1;
                break;
            }
            if c == b'/' {
                self_closing = true;
                self.pos += 1;
                continue;
            }
            self.pos += 1;
        }
        Ok((name, is_close, self_closing))
    }

    fn read_text(&mut self) -> Result<String, PlistError> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c == b'<' {
                break;
            }
            self.pos += 1;
        }
        let raw = String::from_utf8_lossy(&self.input[start..self.pos]).to_string();
        Ok(unescape(&raw))
    }

    fn expect_close(&mut self, expected: &str) -> Result<(), PlistError> {
        self.skip_ws();
        let (name, is_close, _) = self.read_tag()?;
        if !is_close || name != expected {
            return Err(PlistError::MismatchedClose {
                expected: expected.to_string(),
                found: name,
            });
        }
        Ok(())
    }

    fn parse_element(&mut self) -> Result<PlistValue, PlistError> {
        self.skip_ws();
        let (name, is_close, self_closing) = self.read_tag()?;
        if is_close {
            return Err(PlistError::UnexpectedTag(format!("/{name}")));
        }
        match name.as_str() {
            "true" => {
                if !self_closing {
                    self.expect_close("true")?;
                }
                Ok(PlistValue::Bool(true))
            }
            "false" => {
                if !self_closing {
                    self.expect_close("false")?;
                }
                Ok(PlistValue::Bool(false))
            }
            "string" | "key" => {
                let text = self.read_text()?;
                self.expect_close(&name)?;
                Ok(PlistValue::String(text))
            }
            "integer" => {
                let text = self.read_text()?;
                self.expect_close("integer")?;
                text.trim()
                    .parse::<i64>()
                    .map(PlistValue::Integer)
                    .map_err(|_| PlistError::InvalidNumber(text))
            }
            "real" => {
                let text = self.read_text()?;
                self.expect_close("real")?;
                text.trim()
                    .parse::<f64>()
                    .map(PlistValue::Real)
                    .map_err(|_| PlistError::InvalidNumber(text))
            }
            "array" => {
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b'<')
                        && self.input.get(self.pos + 1).copied() == Some(b'/')
                    {
                        self.expect_close("array")?;
                        break;
                    }
                    items.push(self.parse_element()?);
                }
                Ok(PlistValue::Array(items))
            }
            "dict" => {
                let mut pairs = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b'<')
                        && self.input.get(self.pos + 1).copied() == Some(b'/')
                    {
                        self.expect_close("dict")?;
                        break;
                    }
                    let key = match self.parse_element()? {
                        PlistValue::String(s) => s,
                        _ => return Err(PlistError::UnexpectedTag("dict key".to_string())),
                    };
                    let value = self.parse_element()?;
                    pairs.push((key, value));
                }
                Ok(PlistValue::Dict(pairs))
            }
            "plist" => {
                let value = self.parse_element()?;
                self.expect_close("plist")?;
                Ok(value)
            }
            other => Err(PlistError::UnexpectedTag(other.to_string())),
        }
    }
}

fn unescape(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Parses an XML plist document. Returns the value inside `<plist>`.
pub fn parse_plist(input: &str) -> Result<PlistValue, PlistError> {
    let mut parser = Parser::new(input);
    parser.skip_declarations();
    parser.parse_element()
}

/// Parses an XML plist document whose top-level value is a dict.
pub fn parse_plist_dict(input: &str) -> Result<Vec<(String, PlistValue)>, PlistError> {
    match parse_plist(input)? {
        PlistValue::Dict(pairs) => Ok(pairs),
        _ => Err(PlistError::TopLevelNotDict),
    }
}

fn write_value(value: &PlistValue, out: &mut String, indent: usize) {
    let pad = "  ".repeat(indent);
    match value {
        PlistValue::String(s) => {
            out.push_str(&format!("{pad}<string>{}</string>\n", escape(s)));
        }
        PlistValue::Integer(i) => {
            out.push_str(&format!("{pad}<integer>{i}</integer>\n"));
        }
        PlistValue::Real(r) => {
            out.push_str(&format!("{pad}<real>{r}</real>\n"));
        }
        PlistValue::Bool(true) => out.push_str(&format!("{pad}<true/>\n")),
        PlistValue::Bool(false) => out.push_str(&format!("{pad}<false/>\n")),
        PlistValue::Array(items) => {
            out.push_str(&format!("{pad}<array>\n"));
            for item in items {
                write_value(item, out, indent + 1);
            }
            out.push_str(&format!("{pad}</array>\n"));
        }
        PlistValue::Dict(pairs) => {
            out.push_str(&format!("{pad}<dict>\n"));
            for (key, val) in pairs {
                out.push_str(&format!("{}<key>{}</key>\n", "  ".repeat(indent + 1), escape(key)));
                write_value(val, out, indent + 1);
            }
            out.push_str(&format!("{pad}</dict>\n"));
        }
    }
}

/// Writes a plist document for a top-level value.
pub fn write_plist(value: &PlistValue) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n",
    );
    write_value(value, &mut out, 0);
    out.push_str("</plist>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>com.example.app</string>
  <key>CFBundleShortVersionString</key><string>2.3</string>
  <key>CFBundleVersion</key><string>17</string>
  <key>UIRequiresFullScreen</key><true/>
  <key>UISupportedInterfaceOrientations</key>
  <array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationLandscapeLeft</string></array>
  <key>LaunchCount</key><integer>42</integer>
  <key>Volume</key><real>0.75</real>
  <key>Debug</key><false/>
</dict>
</plist>"#;

    #[test]
    fn parses_info_plist_values() {
        let dict = parse_plist_dict(SAMPLE).unwrap();
        let value = PlistValue::Dict(dict);
        assert_eq!(
            value.dict_get("CFBundleIdentifier").and_then(|v| v.as_str()),
            Some("com.example.app")
        );
        assert_eq!(
            value.dict_get("CFBundleShortVersionString").and_then(|v| v.as_str()),
            Some("2.3")
        );
        assert_eq!(value.dict_get("LaunchCount").and_then(|v| v.as_int()), Some(42));
        assert_eq!(value.dict_get("Volume").and_then(|v| v.as_real()), Some(0.75));
        assert_eq!(
            value.dict_get("UIRequiresFullScreen").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(value.dict_get("Debug").and_then(|v| v.as_bool()), Some(false));
        match value.dict_get("UISupportedInterfaceOrientations") {
            Some(PlistValue::Array(items)) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].as_str(), Some("UIInterfaceOrientationPortrait"));
            }
            other => panic!("expected array, got {other:?}"),
        }
    }

    #[test]
    fn write_then_parse_round_trips() {
        let original = PlistValue::Dict(vec![
            ("Name".to_string(), PlistValue::String("Test & <App>".to_string())),
            ("Count".to_string(), PlistValue::Integer(7)),
            ("Ratio".to_string(), PlistValue::Real(1.5)),
            ("Flag".to_string(), PlistValue::Bool(true)),
            (
                "Items".to_string(),
                PlistValue::Array(vec![
                    PlistValue::String("a".to_string()),
                    PlistValue::Integer(3),
                ]),
            ),
        ]);
        let text = write_plist(&original);
        let parsed = parse_plist(&text).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_plist("").is_err());
        assert!(parse_plist("<plist><dict><key>X</key></dict></plist>").is_err());
        assert!(parse_plist("<plist><data>AAAA</data></plist>").is_err());
        assert!(parse_plist("<plist><dict><key>X</key><integer>abc</integer></dict></plist>")
            .is_err());
    }
}
