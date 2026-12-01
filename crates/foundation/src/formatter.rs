//! NSDateFormatter: fixed date-format strings over UTC.
//!
//! Formats and parses the tokens `yyyy`, `yy`, `MMMM`, `MMM`,
//! `MM`, `M`, `dd`, `d`, `HH`, `H`, `mm`, `ss`, `EEE`, `EEEE`.
//! Month and weekday names are English; `locale` is recorded
//! and returned but does not change the names. Dates are UTC:
//! the formatter has no time-zone support.

use std::fmt;

const MONTHS_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const WEEKDAYS_LONG: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const WEEKDAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatterError {
    InvalidFormat(String),
    ParseFailed(String),
}

impl fmt::Display for FormatterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat(m) => write!(f, "invalid date format: {m}"),
            Self::ParseFailed(m) => write!(f, "could not parse date: {m}"),
        }
    }
}

impl std::error::Error for FormatterError {}

/// Broken-down date in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDate {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 is Sunday.
    pub weekday: u32,
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's
/// algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Split seconds since 1970 into a civil date in UTC.
pub fn civil_from_seconds(seconds: f64) -> CivilDate {
    let whole = seconds.floor() as i64;
    let days = whole.div_euclid(86_400);
    let secs = whole.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    CivilDate {
        year,
        month,
        day,
        hour: (secs / 3600) as u32,
        minute: ((secs % 3600) / 60) as u32,
        second: (secs % 60) as u32,
        weekday: (days + 4).rem_euclid(7) as u32,
    }
}

/// A civil date in UTC to seconds since 1970.
pub fn seconds_from_civil(date: &CivilDate) -> f64 {
    (days_from_civil(date.year, date.month, date.day) * 86_400
        + date.hour as i64 * 3600
        + date.minute as i64 * 60
        + date.second as i64) as f64
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Token(&'static str),
}

const TOKENS: [&str; 14] = [
    "yyyy", "MMMM", "EEEE", "MMM", "EEE", "yy", "MM", "dd", "HH", "mm", "ss", "M", "d", "H",
];

fn tokenize(format: &str) -> Result<Vec<Segment>, FormatterError> {
    let mut segments = Vec::new();
    let mut rest = format;
    let mut literal = String::new();
    while !rest.is_empty() {
        let matched = TOKENS.iter().find(|t| rest.starts_with(**t));
        match matched {
            Some(token) => {
                if !literal.is_empty() {
                    segments.push(Segment::Literal(std::mem::take(&mut literal)));
                }
                segments.push(Segment::Token(token));
                rest = &rest[token.len()..];
            }
            None => {
                let ch = rest.chars().next().unwrap();
                if ch.is_ascii_alphabetic() {
                    return Err(FormatterError::InvalidFormat(format!(
                        "unsupported format letter {ch} in {format}"
                    )));
                }
                literal.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    if !literal.is_empty() {
        segments.push(Segment::Literal(literal));
    }
    Ok(segments)
}

fn render_token(token: &str, date: &CivilDate) -> String {
    match token {
        "yyyy" => format!("{:04}", date.year),
        "yy" => format!("{:02}", date.year.rem_euclid(100)),
        "MMMM" => MONTHS_LONG[(date.month - 1) as usize].to_string(),
        "MMM" => MONTHS_SHORT[(date.month - 1) as usize].to_string(),
        "MM" => format!("{:02}", date.month),
        "M" => format!("{}", date.month),
        "dd" => format!("{:02}", date.day),
        "d" => format!("{}", date.day),
        "HH" => format!("{:02}", date.hour),
        "H" => format!("{}", date.hour),
        "mm" => format!("{:02}", date.minute),
        "ss" => format!("{:02}", date.second),
        "EEEE" => WEEKDAYS_LONG[date.weekday as usize].to_string(),
        "EEE" => WEEKDAYS_SHORT[date.weekday as usize].to_string(),
        _ => String::new(),
    }
}

/// A date formatter with a fixed format string and locale.
pub struct NSDateFormatter {
    /// The format string, e.g. `yyyy-MM-dd HH:mm:ss`.
    pub date_format: String,
    /// Locale identifier, e.g. `en_US`. Recorded and returned;
    /// names are always English.
    pub locale: String,
}

impl NSDateFormatter {
    pub fn new(date_format: &str) -> Self {
        Self {
            date_format: date_format.to_string(),
            locale: "en_US".to_string(),
        }
    }

    pub fn with_locale(date_format: &str, locale: &str) -> Self {
        Self {
            date_format: date_format.to_string(),
            locale: locale.to_string(),
        }
    }

    /// Format seconds since 1970 as a string in UTC.
    pub fn string_from_date(&self, seconds: f64) -> Result<String, FormatterError> {
        let segments = tokenize(&self.date_format)?;
        let date = civil_from_seconds(seconds);
        let mut out = String::new();
        for segment in segments {
            match segment {
                Segment::Literal(text) => out.push_str(&text),
                Segment::Token(token) => out.push_str(&render_token(token, &date)),
            }
        }
        Ok(out)
    }

    /// Parse a string in the formatter's format back to seconds
    /// since 1970 (UTC). Weekday names are matched and ignored.
    pub fn date_from_string(&self, text: &str) -> Result<f64, FormatterError> {
        let segments = tokenize(&self.date_format)?;
        let mut rest = text;
        let mut year: i64 = 1970;
        let mut month: u32 = 1;
        let mut day: u32 = 1;
        let mut hour: u32 = 0;
        let mut minute: u32 = 0;
        let mut second: u32 = 0;
        for segment in segments {
            match segment {
                Segment::Literal(literal) => {
                    if let Some(next) = rest.strip_prefix(literal.as_str()) {
                        rest = next;
                    } else {
                        return Err(FormatterError::ParseFailed(format!(
                            "expected {literal:?} in {text:?}"
                        )));
                    }
                }
                Segment::Token(token) => {
                    let (value, used) = parse_token(token, rest)?;
                    rest = &rest[used..];
                    match token {
                        "yyyy" | "yy" => {
                            year = value;
                            if token == "yy" {
                                year += 2000;
                            }
                        }
                        "MMMM" | "MMM" | "MM" | "M" => month = value as u32,
                        "dd" | "d" => day = value as u32,
                        "HH" | "H" => hour = value as u32,
                        "mm" => minute = value as u32,
                        "ss" => second = value as u32,
                        _ => {}
                    }
                }
            }
        }
        if month < 1 || month > 12 || day < 1 || day > days_in_month(year, month) {
            return Err(FormatterError::ParseFailed(format!(
                "no such date {year}-{month}-{day}"
            )));
        }
        if hour > 23 || minute > 59 || second > 60 {
            return Err(FormatterError::ParseFailed(format!(
                "bad time {hour}:{minute}:{second}"
            )));
        }
        Ok(seconds_from_civil(&CivilDate {
            year,
            month,
            day,
            hour,
            minute,
            second,
            weekday: 0,
        }))
    }
}

fn parse_digits(rest: &str, fixed: usize) -> Result<(i64, usize), FormatterError> {
    let take = if fixed == 0 {
        rest.chars().take_while(|c| c.is_ascii_digit()).count()
    } else {
        fixed.min(rest.len())
    };
    let digits: String = rest.chars().take(take).collect();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(FormatterError::ParseFailed(format!(
            "expected digits at {rest:?}"
        )));
    }
    let value: i64 = digits
        .parse()
        .map_err(|_| FormatterError::ParseFailed(format!("bad number {digits}")))?;
    Ok((value, digits.len()))
}

fn parse_token(token: &str, rest: &str) -> Result<(i64, usize), FormatterError> {
    match token {
        "yyyy" => parse_digits(rest, 4),
        "yy" | "MM" | "dd" | "HH" | "mm" | "ss" => parse_digits(rest, 2),
        "M" | "d" | "H" => parse_digits(rest, 0),
        "MMMM" => {
            for (i, name) in MONTHS_LONG.iter().enumerate() {
                if rest.starts_with(name) {
                    return Ok(((i + 1) as i64, name.len()));
                }
            }
            Err(FormatterError::ParseFailed(format!(
                "expected a month name at {rest:?}"
            )))
        }
        "MMM" => {
            for (i, name) in MONTHS_SHORT.iter().enumerate() {
                if rest.starts_with(name) {
                    return Ok(((i + 1) as i64, name.len()));
                }
            }
            Err(FormatterError::ParseFailed(format!(
                "expected a short month name at {rest:?}"
            )))
        }
        "EEEE" => {
            for name in WEEKDAYS_LONG {
                if rest.starts_with(name) {
                    return Ok((0, name.len()));
                }
            }
            Err(FormatterError::ParseFailed(format!(
                "expected a weekday name at {rest:?}"
            )))
        }
        "EEE" => {
            for name in WEEKDAYS_SHORT {
                if rest.starts_with(name) {
                    return Ok((0, name.len()));
                }
            }
            Err(FormatterError::ParseFailed(format!(
                "expected a short weekday name at {rest:?}"
            )))
        }
        _ => Err(FormatterError::InvalidFormat(format!(
            "unsupported token {token}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_known_date_in_utc() {
        let formatter = NSDateFormatter::new("yyyy-MM-dd HH:mm:ss");
        // 2026-11-30 05:00:00 UTC.
        let seconds = 1_796_014_800.0;
        assert_eq!(
            formatter.string_from_date(seconds).unwrap(),
            "2026-11-30 05:00:00"
        );
        let date = civil_from_seconds(seconds);
        assert_eq!(
            (date.year, date.month, date.day, date.hour),
            (2026, 11, 30, 5)
        );
        assert_eq!(date.weekday, 1);
    }

    #[test]
    fn formats_names_and_round_trips() {
        let formatter = NSDateFormatter::new("EEEE, MMMM d, yyyy");
        // 2026-11-30 00:00:00 UTC; the format carries no time.
        let seconds = 1_795_996_800.0;
        assert_eq!(
            formatter.string_from_date(seconds).unwrap(),
            "Monday, November 30, 2026"
        );
        assert_eq!(
            formatter.date_from_string("Monday, November 30, 2026").unwrap(),
            seconds
        );
        let short = NSDateFormatter::new("EEE, MMM d, yy");
        assert_eq!(short.string_from_date(seconds).unwrap(), "Mon, Nov 30, 26");
        assert_eq!(short.date_from_string("Mon, Nov 30, 26").unwrap(), seconds);
    }

    #[test]
    fn epoch_and_leap_day() {
        let formatter = NSDateFormatter::new("yyyy-MM-dd");
        assert_eq!(formatter.string_from_date(0.0).unwrap(), "1970-01-01");
        assert_eq!(formatter.date_from_string("1970-01-01").unwrap(), 0.0);
        // 2024-02-29 00:00:00 UTC.
        assert_eq!(
            formatter.string_from_date(1_709_164_800.0).unwrap(),
            "2024-02-29"
        );
        assert_eq!(
            formatter.date_from_string("2024-02-29").unwrap(),
            1_709_164_800.0
        );
        assert!(formatter.date_from_string("2023-02-29").is_err());
        assert!(formatter.date_from_string("2026-13-01").is_err());
        assert!(formatter.date_from_string("not a date").is_err());
    }

    #[test]
    fn invalid_format_letters_are_rejected() {
        let formatter = NSDateFormatter::new("yyyy-QQ-dd");
        assert!(matches!(
            formatter.string_from_date(0.0),
            Err(FormatterError::InvalidFormat(_))
        ));
        let locale = NSDateFormatter::with_locale("yyyy-MM-dd", "fr_FR");
        assert_eq!(locale.locale, "fr_FR");
        assert_eq!(locale.string_from_date(0.0).unwrap(), "1970-01-01");
    }
}
