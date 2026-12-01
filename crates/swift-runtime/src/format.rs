//! Swift string interpolation with format specifiers.
//!
//! Milestone 37. A small subset of Swift's `\(...)`
//! interpolation: `\(name)` substitutes a value, and
//! `\(name, format: "spec")` formats it. The specifiers are
//! the ones this runtime needs, not all of `String(format:)`:
//!
//! - `.Nf`: a float with N digits after the point (`".2f"`)
//! - `0Nd`: an integer zero-padded to width N (`"03d"`)
//! - `Nd`: an integer padded with spaces to width N (`"3d"`)
//! - `.Ns`: text cut to N characters (`".5s"`)
//!
//! Anything else is a typed error, not a silently wrong string.
//! `\\(` in the template is a literal `\(`.

use super::SwiftError;

/// A value an interpolation can substitute.
#[derive(Debug, Clone, PartialEq)]
pub enum InterpValue {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
}

impl From<i64> for InterpValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for InterpValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<&str> for InterpValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<bool> for InterpValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

fn format_value(value: &InterpValue, spec: Option<&str>) -> Result<String, SwiftError> {
    let Some(spec) = spec else {
        return Ok(match value {
            InterpValue::Int(v) => v.to_string(),
            InterpValue::Float(v) => {
                if v.fract() == 0.0 {
                    format!("{v:.0}")
                } else {
                    v.to_string()
                }
            }
            InterpValue::Text(v) => v.clone(),
            InterpValue::Bool(v) => v.to_string(),
        });
    };
    let spec = spec.trim();
    if let Some(digits) = spec.strip_suffix('f').and_then(|s| s.strip_prefix('.')) {
        let places: usize = digits.parse().map_err(|_| {
            SwiftError::InvalidInterpolation(format!(
                "bad float format \".{digits}f\""
            ))
        })?;
        return match value {
            InterpValue::Float(v) => Ok(format!("{v:.places$}")),
            InterpValue::Int(v) => Ok(format!("{:.places$}", *v as f64)),
            _ => Err(SwiftError::InvalidInterpolation(format!(
                "float format \".{digits}f\" needs a number"
            ))),
        };
    }
    if let Some(width) = spec.strip_suffix('d') {
        let (zero_pad, width) = match width.strip_prefix('0') {
            Some(rest) => (true, rest),
            None => (false, width),
        };
        let width: usize = width.parse().map_err(|_| {
            SwiftError::InvalidInterpolation(format!(
                "bad integer format \"{spec}\""
            ))
        })?;
        return match value {
            InterpValue::Int(v) => {
                if zero_pad {
                    Ok(format!("{v:0width$}"))
                } else {
                    Ok(format!("{v:width$}"))
                }
            }
            _ => Err(SwiftError::InvalidInterpolation(format!(
                "integer format \"{spec}\" needs an integer"
            ))),
        };
    }
    if let Some(count) = spec.strip_suffix('s').and_then(|s| s.strip_prefix('.')) {
        let count: usize = count.parse().map_err(|_| {
            SwiftError::InvalidInterpolation(format!(
                "bad text format \".{count}s\""
            ))
        })?;
        return match value {
            InterpValue::Text(v) => {
                Ok(v.chars().take(count).collect())
            }
            _ => Err(SwiftError::InvalidInterpolation(format!(
                "text format \".{count}s\" needs text"
            ))),
        };
    }
    Err(SwiftError::InvalidInterpolation(format!(
        "unsupported format \"{spec}\""
    )))
}

/// Fill a template: `\(name)` substitutes the value named
/// `name`, `\(name, format: "spec")` formats it. `\\(` is a
/// literal `\(`. An unknown name or a malformed interpolation
/// is a typed error.
pub fn format_interpolated(
    template: &str,
    values: &[(&str, InterpValue)],
) -> Result<String, SwiftError> {
    let mut out = String::new();
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // `\\(` is a literal `\(`; `\(` opens an interpolation.
        if chars[i] == '\\'
            && chars.get(i + 1) == Some(&'\\')
            && chars.get(i + 2) == Some(&'(')
        {
            out.push_str("\\(");
            i += 3;
            continue;
        }
        if chars[i] != '\\' || chars.get(i + 1) != Some(&'(') {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // `\( ... )`
        let mut j = i + 2;
        let mut depth = 1;
        while j < chars.len() && depth > 0 {
            match chars[j] {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth > 0 {
                j += 1;
            }
        }
        if depth != 0 {
            return Err(SwiftError::InvalidInterpolation(
                "unterminated \\( in template".to_string(),
            ));
        }
        let inner: String = chars[i + 2..j].iter().collect();
        let (name, spec) = match inner.split_once(", format:") {
            Some((name, spec)) => {
                let spec = spec.trim().trim_matches('"');
                (name.trim(), Some(spec))
            }
            None => (inner.trim(), None),
        };
        if name.is_empty() {
            return Err(SwiftError::InvalidInterpolation(
                "empty \\( in template".to_string(),
            ));
        }
        let value = values
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v)
            .ok_or_else(|| {
                SwiftError::UnknownInterpolation(name.to_string())
            })?;
        out.push_str(&format_value(value, spec)?);
        i = j + 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values() -> Vec<(&'static str, InterpValue)> {
        vec![
            ("name", InterpValue::Text("ada".to_string())),
            ("n", InterpValue::Int(42)),
            ("pi", InterpValue::Float(3.14159)),
            ("on", InterpValue::Bool(true)),
        ]
    }

    #[test]
    fn plain_substitution() {
        let out = format_interpolated(
            "hello \\(name), you have \\(n) messages",
            &values(),
        )
        .unwrap();
        assert_eq!(out, "hello ada, you have 42 messages");
    }

    #[test]
    fn float_and_int_formats() {
        let out = format_interpolated(
            r#"pi is \(pi, format: ".2f"), padded \(n, format: "03d")"#,
            &values(),
        )
        .unwrap();
        assert_eq!(out, "pi is 3.14, padded 042");
        let out = format_interpolated(
            r#"wide \(n, format: "5d")"#,
            &values(),
        )
        .unwrap();
        assert_eq!(out, "wide    42");
    }

    #[test]
    fn text_format_truncates() {
        let out = format_interpolated(
            r#"\(name, format: ".2s")"#,
            &values(),
        )
        .unwrap();
        assert_eq!(out, "ad");
    }

    #[test]
    fn escaped_paren_is_literal() {
        let out =
            format_interpolated(r"literal \\(name) here", &values()).unwrap();
        assert_eq!(out, "literal \\(name) here");
    }

    #[test]
    fn unknown_name_and_bad_formats_are_errors() {
        assert!(matches!(
            format_interpolated("\\(missing)", &values()),
            Err(SwiftError::UnknownInterpolation(_))
        ));
        assert!(matches!(
            format_interpolated(
                r#"\(n, format: ".2f")"#,
                &[("n", InterpValue::Text("x".to_string()))]
            ),
            Err(SwiftError::InvalidInterpolation(_))
        ));
        assert!(matches!(
            format_interpolated(
                r#"\(n, format: "xx")"#,
                &values()
            ),
            Err(SwiftError::InvalidInterpolation(_))
        ));
        assert!(matches!(
            format_interpolated("\\(n", &values()),
            Err(SwiftError::InvalidInterpolation(_))
        ));
    }

    #[test]
    fn bool_and_plain_float_render() {
        let out =
            format_interpolated("on=\\(on) pi=\\(pi)", &values()).unwrap();
        assert_eq!(out, "on=true pi=3.14159");
    }
}
