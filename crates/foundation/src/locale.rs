//! `NSLocale`, `NSTimeZone`, `NSCalendar`, and
//! `NSMeasurement`/`NSUnit`.
//!
//! Dates are seconds since 1970, the same epoch `NSDate`
//! uses. Calendar math uses Howard Hinnant's civil-date
//! algorithm. Time zones are fixed tables: a standard offset,
//! an optional daylight offset, and DST transition rules for
//! the zones that observe it. Measurements convert through a
//! base unit (meters, grams, degrees Celsius).

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocaleError {
    UnknownLocale(String),
    UnknownTimeZone(String),
    DimensionMismatch { from: String, to: String },
    InvalidComponents(String),
}

impl fmt::Display for LocaleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownLocale(id) => write!(f, "unknown locale: {id}"),
            Self::UnknownTimeZone(name) => write!(f, "unknown time zone: {name}"),
            Self::DimensionMismatch { from, to } => {
                write!(f, "cannot convert {from} to {to}")
            }
            Self::InvalidComponents(m) => write!(f, "invalid date components: {m}"),
        }
    }
}

impl std::error::Error for LocaleError {}

// ---------------------------------------------------------------
// Civil dates (Howard Hinnant's algorithm, UTC)
// ---------------------------------------------------------------

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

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

/// Weekday of a day count since 1970-01-01: 0 is Sunday.
/// 1970-01-01 was a Thursday.
fn weekday_of_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// Day of month of the nth `weekday` (0 is Sunday) of a month.
fn nth_weekday(year: i64, month: u32, weekday: u32, n: u32) -> u32 {
    let first = weekday_of_days(days_from_civil(year, month, 1));
    let offset = (weekday + 7 - first) % 7;
    1 + offset + 7 * (n - 1)
}

/// Day of month of the last `weekday` of a month.
fn last_weekday(year: i64, month: u32, weekday: u32) -> u32 {
    let dim = days_in_month(year, month);
    let last = weekday_of_days(days_from_civil(year, month, dim));
    dim - (last + 7 - weekday) % 7
}

// ---------------------------------------------------------------
// NSDateComponents / NSCalendar
// ---------------------------------------------------------------

/// Broken-down date. Weekday is 0 for Sunday.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NSDateComponents {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub weekday: u32,
}

/// Gregorian calendar over seconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NSCalendar {
    pub identifier: &'static str,
}

impl NSCalendar {
    pub fn gregorian() -> Self {
        Self {
            identifier: "gregorian",
        }
    }

    pub fn current() -> Self {
        Self::gregorian()
    }

    /// Break a date into components in UTC.
    pub fn components(&self, date: f64) -> NSDateComponents {
        let whole = date.floor() as i64;
        let days = whole.div_euclid(86_400);
        let secs = whole.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        NSDateComponents {
            year,
            month,
            day,
            hour: (secs / 3600) as u32,
            minute: ((secs % 3600) / 60) as u32,
            second: (secs % 60) as u32,
            weekday: weekday_of_days(days),
        }
    }

    /// Build a date from components in UTC.
    pub fn date_from_components(&self, c: NSDateComponents) -> Result<f64, LocaleError> {
        if !(1..=12).contains(&c.month) || c.day < 1 || c.day > days_in_month(c.year, c.month) {
            return Err(LocaleError::InvalidComponents(format!(
                "{}-{}-{} is not a date",
                c.year, c.month, c.day
            )));
        }
        if c.hour > 23 || c.minute > 59 || c.second > 60 {
            return Err(LocaleError::InvalidComponents(format!(
                "{}:{}:{} is not a time",
                c.hour, c.minute, c.second
            )));
        }
        Ok(days_from_civil(c.year, c.month, c.day) as f64 * 86_400.0
            + c.hour as f64 * 3600.0
            + c.minute as f64 * 60.0
            + c.second as f64)
    }

    /// Add days, hours, and minutes to a date.
    pub fn date_by_adding(&self, date: f64, days: i64, hours: i64, minutes: i64) -> f64 {
        date + days as f64 * 86_400.0 + hours as f64 * 3600.0 + minutes as f64 * 60.0
    }

    pub fn days_in_month(&self, year: i64, month: u32) -> u32 {
        days_in_month(year, month)
    }

    pub fn is_leap_year(&self, year: i64) -> bool {
        is_leap(year)
    }

    /// Weekday of a date in UTC, 0 is Sunday.
    pub fn weekday_of(&self, date: f64) -> u32 {
        weekday_of_days((date.floor() as i64).div_euclid(86_400))
    }

    /// Midnight UTC starting the date's day.
    pub fn start_of_day(&self, date: f64) -> f64 {
        (date.floor() as i64).div_euclid(86_400) as f64 * 86_400.0
    }
}

// ---------------------------------------------------------------
// NSTimeZone
// ---------------------------------------------------------------

/// When a zone's daylight time starts and ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DstRule {
    /// US: second Sunday of March to first Sunday of November,
    /// transitions at 02:00 local time.
    Us,
    /// EU: last Sunday of March to last Sunday of October,
    /// transitions at 01:00 UTC.
    Eu,
    /// Australia: first Sunday of October (02:00 standard)
    /// to first Sunday of April (03:00 daylight).
    Au,
    /// New Zealand: last Sunday of September (02:00 standard)
    /// to first Sunday of April (03:00 daylight).
    Nz,
    /// Egypt (since 2023): last Friday of April (00:00
    /// standard) to last Thursday of October (24:00 daylight).
    Eg,
    /// No daylight time.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZoneDef {
    name: &'static str,
    std_offset: i64,
    dst_offset: i64,
    rule: DstRule,
    std_abbr: &'static str,
    dst_abbr: &'static str,
}

const ZONES: &[ZoneDef] = &[
    ZoneDef {
        name: "UTC",
        std_offset: 0,
        dst_offset: 0,
        rule: DstRule::None,
        std_abbr: "UTC",
        dst_abbr: "UTC",
    },
    ZoneDef {
        name: "America/New_York",
        std_offset: -5 * 3600,
        dst_offset: -4 * 3600,
        rule: DstRule::Us,
        std_abbr: "EST",
        dst_abbr: "EDT",
    },
    ZoneDef {
        name: "America/Los_Angeles",
        std_offset: -8 * 3600,
        dst_offset: -7 * 3600,
        rule: DstRule::Us,
        std_abbr: "PST",
        dst_abbr: "PDT",
    },
    ZoneDef {
        name: "Europe/London",
        std_offset: 0,
        dst_offset: 3600,
        rule: DstRule::Eu,
        std_abbr: "GMT",
        dst_abbr: "BST",
    },
    ZoneDef {
        name: "Europe/Paris",
        std_offset: 3600,
        dst_offset: 2 * 3600,
        rule: DstRule::Eu,
        std_abbr: "CET",
        dst_abbr: "CEST",
    },
    ZoneDef {
        name: "Asia/Kolkata",
        std_offset: 5 * 3600 + 1800,
        dst_offset: 5 * 3600 + 1800,
        rule: DstRule::None,
        std_abbr: "IST",
        dst_abbr: "IST",
    },
    ZoneDef {
        name: "Asia/Tokyo",
        std_offset: 9 * 3600,
        dst_offset: 9 * 3600,
        rule: DstRule::None,
        std_abbr: "JST",
        dst_abbr: "JST",
    },
    ZoneDef {
        name: "GMT",
        std_offset: 0,
        dst_offset: 0,
        rule: DstRule::None,
        std_abbr: "GMT",
        dst_abbr: "GMT",
    },
    ZoneDef {
        name: "America/Chicago",
        std_offset: -6 * 3600,
        dst_offset: -5 * 3600,
        rule: DstRule::Us,
        std_abbr: "CST",
        dst_abbr: "CDT",
    },
    ZoneDef {
        name: "America/Denver",
        std_offset: -7 * 3600,
        dst_offset: -6 * 3600,
        rule: DstRule::Us,
        std_abbr: "MST",
        dst_abbr: "MDT",
    },
    ZoneDef {
        name: "America/Toronto",
        std_offset: -5 * 3600,
        dst_offset: -4 * 3600,
        rule: DstRule::Us,
        std_abbr: "EST",
        dst_abbr: "EDT",
    },
    ZoneDef {
        name: "America/Anchorage",
        std_offset: -9 * 3600,
        dst_offset: -8 * 3600,
        rule: DstRule::Us,
        std_abbr: "AKST",
        dst_abbr: "AKDT",
    },
    ZoneDef {
        name: "America/St_Johns",
        std_offset: -3 * 3600 - 1800,
        dst_offset: -2 * 3600 - 1800,
        rule: DstRule::Us,
        std_abbr: "NST",
        dst_abbr: "NDT",
    },
    // Brazil abolished daylight time in 2019: standard only.
    ZoneDef {
        name: "America/Sao_Paulo",
        std_offset: -3 * 3600,
        dst_offset: -3 * 3600,
        rule: DstRule::None,
        std_abbr: "-03",
        dst_abbr: "-03",
    },
    // Mexico abolished daylight time in 2022 (US-border
    // municipalities excepted; not modeled): standard only.
    ZoneDef {
        name: "America/Mexico_City",
        std_offset: -6 * 3600,
        dst_offset: -6 * 3600,
        rule: DstRule::None,
        std_abbr: "-06",
        dst_abbr: "-06",
    },
    ZoneDef {
        name: "Pacific/Honolulu",
        std_offset: -10 * 3600,
        dst_offset: -10 * 3600,
        rule: DstRule::None,
        std_abbr: "HST",
        dst_abbr: "HST",
    },
    ZoneDef {
        name: "Atlantic/Reykjavik",
        std_offset: 0,
        dst_offset: 0,
        rule: DstRule::None,
        std_abbr: "GMT",
        dst_abbr: "GMT",
    },
    ZoneDef {
        name: "Europe/Berlin",
        std_offset: 3600,
        dst_offset: 2 * 3600,
        rule: DstRule::Eu,
        std_abbr: "CET",
        dst_abbr: "CEST",
    },
    ZoneDef {
        name: "Europe/Madrid",
        std_offset: 3600,
        dst_offset: 2 * 3600,
        rule: DstRule::Eu,
        std_abbr: "CET",
        dst_abbr: "CEST",
    },
    ZoneDef {
        name: "Europe/Rome",
        std_offset: 3600,
        dst_offset: 2 * 3600,
        rule: DstRule::Eu,
        std_abbr: "CET",
        dst_abbr: "CEST",
    },
    ZoneDef {
        name: "Europe/Moscow",
        std_offset: 3 * 3600,
        dst_offset: 3 * 3600,
        rule: DstRule::None,
        std_abbr: "MSK",
        dst_abbr: "MSK",
    },
    ZoneDef {
        name: "Africa/Cairo",
        std_offset: 2 * 3600,
        dst_offset: 3 * 3600,
        rule: DstRule::Eg,
        std_abbr: "EET",
        dst_abbr: "EEST",
    },
    ZoneDef {
        name: "Asia/Dubai",
        std_offset: 4 * 3600,
        dst_offset: 4 * 3600,
        rule: DstRule::None,
        std_abbr: "GST",
        dst_abbr: "GST",
    },
    ZoneDef {
        name: "Asia/Karachi",
        std_offset: 5 * 3600,
        dst_offset: 5 * 3600,
        rule: DstRule::None,
        std_abbr: "PKT",
        dst_abbr: "PKT",
    },
    ZoneDef {
        name: "Asia/Dhaka",
        std_offset: 6 * 3600,
        dst_offset: 6 * 3600,
        rule: DstRule::None,
        std_abbr: "+06",
        dst_abbr: "+06",
    },
    ZoneDef {
        name: "Asia/Bangkok",
        std_offset: 7 * 3600,
        dst_offset: 7 * 3600,
        rule: DstRule::None,
        std_abbr: "ICT",
        dst_abbr: "ICT",
    },
    ZoneDef {
        name: "Asia/Jakarta",
        std_offset: 7 * 3600,
        dst_offset: 7 * 3600,
        rule: DstRule::None,
        std_abbr: "WIB",
        dst_abbr: "WIB",
    },
    ZoneDef {
        name: "Asia/Shanghai",
        std_offset: 8 * 3600,
        dst_offset: 8 * 3600,
        rule: DstRule::None,
        std_abbr: "CST",
        dst_abbr: "CST",
    },
    ZoneDef {
        name: "Asia/Singapore",
        std_offset: 8 * 3600,
        dst_offset: 8 * 3600,
        rule: DstRule::None,
        std_abbr: "SGT",
        dst_abbr: "SGT",
    },
    ZoneDef {
        name: "Asia/Hong_Kong",
        std_offset: 8 * 3600,
        dst_offset: 8 * 3600,
        rule: DstRule::None,
        std_abbr: "HKT",
        dst_abbr: "HKT",
    },
    ZoneDef {
        name: "Asia/Taipei",
        std_offset: 8 * 3600,
        dst_offset: 8 * 3600,
        rule: DstRule::None,
        std_abbr: "CST",
        dst_abbr: "CST",
    },
    ZoneDef {
        name: "Asia/Seoul",
        std_offset: 9 * 3600,
        dst_offset: 9 * 3600,
        rule: DstRule::None,
        std_abbr: "KST",
        dst_abbr: "KST",
    },
    ZoneDef {
        name: "Asia/Colombo",
        std_offset: 5 * 3600 + 1800,
        dst_offset: 5 * 3600 + 1800,
        rule: DstRule::None,
        std_abbr: "+0530",
        dst_abbr: "+0530",
    },
    ZoneDef {
        name: "Asia/Kathmandu",
        std_offset: 5 * 3600 + 2700,
        dst_offset: 5 * 3600 + 2700,
        rule: DstRule::None,
        std_abbr: "+0545",
        dst_abbr: "+0545",
    },
    ZoneDef {
        name: "Australia/Sydney",
        std_offset: 10 * 3600,
        dst_offset: 11 * 3600,
        rule: DstRule::Au,
        std_abbr: "AEST",
        dst_abbr: "AEDT",
    },
    ZoneDef {
        name: "Pacific/Auckland",
        std_offset: 12 * 3600,
        dst_offset: 13 * 3600,
        rule: DstRule::Nz,
        std_abbr: "NZST",
        dst_abbr: "NZDT",
    },
    ZoneDef {
        name: "Etc/GMT-14",
        std_offset: 50400,
        dst_offset: 50400,
        rule: DstRule::None,
        std_abbr: "+14",
        dst_abbr: "+14",
    },
    ZoneDef {
        name: "Etc/GMT-13",
        std_offset: 46800,
        dst_offset: 46800,
        rule: DstRule::None,
        std_abbr: "+13",
        dst_abbr: "+13",
    },
    ZoneDef {
        name: "Etc/GMT-12",
        std_offset: 43200,
        dst_offset: 43200,
        rule: DstRule::None,
        std_abbr: "+12",
        dst_abbr: "+12",
    },
    ZoneDef {
        name: "Etc/GMT-11",
        std_offset: 39600,
        dst_offset: 39600,
        rule: DstRule::None,
        std_abbr: "+11",
        dst_abbr: "+11",
    },
    ZoneDef {
        name: "Etc/GMT-10",
        std_offset: 36000,
        dst_offset: 36000,
        rule: DstRule::None,
        std_abbr: "+10",
        dst_abbr: "+10",
    },
    ZoneDef {
        name: "Etc/GMT-9",
        std_offset: 32400,
        dst_offset: 32400,
        rule: DstRule::None,
        std_abbr: "+09",
        dst_abbr: "+09",
    },
    ZoneDef {
        name: "Etc/GMT-8",
        std_offset: 28800,
        dst_offset: 28800,
        rule: DstRule::None,
        std_abbr: "+08",
        dst_abbr: "+08",
    },
    ZoneDef {
        name: "Etc/GMT-7",
        std_offset: 25200,
        dst_offset: 25200,
        rule: DstRule::None,
        std_abbr: "+07",
        dst_abbr: "+07",
    },
    ZoneDef {
        name: "Etc/GMT-6",
        std_offset: 21600,
        dst_offset: 21600,
        rule: DstRule::None,
        std_abbr: "+06",
        dst_abbr: "+06",
    },
    ZoneDef {
        name: "Etc/GMT-5",
        std_offset: 18000,
        dst_offset: 18000,
        rule: DstRule::None,
        std_abbr: "+05",
        dst_abbr: "+05",
    },
    ZoneDef {
        name: "Etc/GMT-4",
        std_offset: 14400,
        dst_offset: 14400,
        rule: DstRule::None,
        std_abbr: "+04",
        dst_abbr: "+04",
    },
    ZoneDef {
        name: "Etc/GMT-3",
        std_offset: 10800,
        dst_offset: 10800,
        rule: DstRule::None,
        std_abbr: "+03",
        dst_abbr: "+03",
    },
    ZoneDef {
        name: "Etc/GMT-2",
        std_offset: 7200,
        dst_offset: 7200,
        rule: DstRule::None,
        std_abbr: "+02",
        dst_abbr: "+02",
    },
    ZoneDef {
        name: "Etc/GMT-1",
        std_offset: 3600,
        dst_offset: 3600,
        rule: DstRule::None,
        std_abbr: "+01",
        dst_abbr: "+01",
    },
    ZoneDef {
        name: "Etc/GMT+1",
        std_offset: -3600,
        dst_offset: -3600,
        rule: DstRule::None,
        std_abbr: "-01",
        dst_abbr: "-01",
    },
    ZoneDef {
        name: "Etc/GMT+2",
        std_offset: -7200,
        dst_offset: -7200,
        rule: DstRule::None,
        std_abbr: "-02",
        dst_abbr: "-02",
    },
    ZoneDef {
        name: "Etc/GMT+3",
        std_offset: -10800,
        dst_offset: -10800,
        rule: DstRule::None,
        std_abbr: "-03",
        dst_abbr: "-03",
    },
    ZoneDef {
        name: "Etc/GMT+4",
        std_offset: -14400,
        dst_offset: -14400,
        rule: DstRule::None,
        std_abbr: "-04",
        dst_abbr: "-04",
    },
    ZoneDef {
        name: "Etc/GMT+5",
        std_offset: -18000,
        dst_offset: -18000,
        rule: DstRule::None,
        std_abbr: "-05",
        dst_abbr: "-05",
    },
    ZoneDef {
        name: "Etc/GMT+6",
        std_offset: -21600,
        dst_offset: -21600,
        rule: DstRule::None,
        std_abbr: "-06",
        dst_abbr: "-06",
    },
    ZoneDef {
        name: "Etc/GMT+7",
        std_offset: -25200,
        dst_offset: -25200,
        rule: DstRule::None,
        std_abbr: "-07",
        dst_abbr: "-07",
    },
    ZoneDef {
        name: "Etc/GMT+8",
        std_offset: -28800,
        dst_offset: -28800,
        rule: DstRule::None,
        std_abbr: "-08",
        dst_abbr: "-08",
    },
    ZoneDef {
        name: "Etc/GMT+9",
        std_offset: -32400,
        dst_offset: -32400,
        rule: DstRule::None,
        std_abbr: "-09",
        dst_abbr: "-09",
    },
    ZoneDef {
        name: "Etc/GMT+10",
        std_offset: -36000,
        dst_offset: -36000,
        rule: DstRule::None,
        std_abbr: "-10",
        dst_abbr: "-10",
    },
    ZoneDef {
        name: "Etc/GMT+11",
        std_offset: -39600,
        dst_offset: -39600,
        rule: DstRule::None,
        std_abbr: "-11",
        dst_abbr: "-11",
    },
    ZoneDef {
        name: "Etc/GMT+12",
        std_offset: -43200,
        dst_offset: -43200,
        rule: DstRule::None,
        std_abbr: "-12",
        dst_abbr: "-12",
    },
    ZoneDef {
        name: "GMT+03:30",
        std_offset: 12600,
        dst_offset: 12600,
        rule: DstRule::None,
        std_abbr: "GMT+03:30",
        dst_abbr: "GMT+03:30",
    },
    ZoneDef {
        name: "GMT+04:30",
        std_offset: 16200,
        dst_offset: 16200,
        rule: DstRule::None,
        std_abbr: "GMT+04:30",
        dst_abbr: "GMT+04:30",
    },
    ZoneDef {
        name: "GMT+05:30",
        std_offset: 19800,
        dst_offset: 19800,
        rule: DstRule::None,
        std_abbr: "GMT+05:30",
        dst_abbr: "GMT+05:30",
    },
    ZoneDef {
        name: "GMT+05:45",
        std_offset: 20700,
        dst_offset: 20700,
        rule: DstRule::None,
        std_abbr: "GMT+05:45",
        dst_abbr: "GMT+05:45",
    },
    ZoneDef {
        name: "GMT+06:30",
        std_offset: 23400,
        dst_offset: 23400,
        rule: DstRule::None,
        std_abbr: "GMT+06:30",
        dst_abbr: "GMT+06:30",
    },
    ZoneDef {
        name: "GMT+08:45",
        std_offset: 31500,
        dst_offset: 31500,
        rule: DstRule::None,
        std_abbr: "GMT+08:45",
        dst_abbr: "GMT+08:45",
    },
    ZoneDef {
        name: "GMT+09:30",
        std_offset: 34200,
        dst_offset: 34200,
        rule: DstRule::None,
        std_abbr: "GMT+09:30",
        dst_abbr: "GMT+09:30",
    },
    ZoneDef {
        name: "GMT+10:30",
        std_offset: 37800,
        dst_offset: 37800,
        rule: DstRule::None,
        std_abbr: "GMT+10:30",
        dst_abbr: "GMT+10:30",
    },
    ZoneDef {
        name: "GMT-03:30",
        std_offset: -12600,
        dst_offset: -12600,
        rule: DstRule::None,
        std_abbr: "GMT-03:30",
        dst_abbr: "GMT-03:30",
    },
];

/// A fixed time zone with DST rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NSTimeZone {
    def: ZoneDef,
}

impl NSTimeZone {
    pub fn with_name(name: &str) -> Result<Self, LocaleError> {
        ZONES
            .iter()
            .find(|z| z.name == name)
            .map(|def| Self { def: *def })
            .ok_or_else(|| LocaleError::UnknownTimeZone(name.to_string()))
    }

    /// The zone the host reports for this device. Cached after
    /// the first resolution; `reset_system_time_zone` re-reads
    /// the sources.
    pub fn system_time_zone() -> Self {
        let mut slot = SYSTEM_ZONE.lock().unwrap();
        if let Some(zone) = *slot {
            return zone;
        }
        let zone = resolve_from_host().unwrap_or_else(Self::utc);
        *slot = Some(zone);
        zone
    }

    /// Re-read the host sources. A source set that yields no
    /// usable zone leaves the previously resolved zone in
    /// place (UTC before the first successful resolution),
    /// matching the host-zone rule that a bad name changes
    /// nothing.
    pub fn reset_system_time_zone() -> Self {
        let mut slot = SYSTEM_ZONE.lock().unwrap();
        if let Some(zone) = resolve_from_host() {
            *slot = Some(zone);
        }
        slot.unwrap_or_else(Self::utc)
    }

    pub fn local_time_zone() -> Self {
        Self::system_time_zone()
    }

    fn utc() -> Self {
        Self { def: ZONES[0] }
    }

    pub fn name(&self) -> &'static str {
        self.def.name
    }

    /// Offset from GMT at this date, in seconds, including DST.
    pub fn seconds_from_gmt(&self, date: f64) -> i64 {
        if self.is_daylight_saving_time(date) {
            self.def.dst_offset
        } else {
            self.def.std_offset
        }
    }

    pub fn is_daylight_saving_time(&self, date: f64) -> bool {
        match self.def.rule {
            DstRule::None => false,
            DstRule::Us => {
                let year = civil_from_days((date.floor() as i64).div_euclid(86_400)).0;
                let start_day = nth_weekday(year, 3, 0, 2);
                let end_day = nth_weekday(year, 11, 0, 1);
                let start = days_from_civil(year, 3, start_day) as f64 * 86_400.0 + 2.0 * 3600.0
                    - self.def.std_offset as f64;
                let end = days_from_civil(year, 11, end_day) as f64 * 86_400.0 + 2.0 * 3600.0
                    - self.def.dst_offset as f64;
                date >= start && date < end
            }
            DstRule::Eu => {
                let year = civil_from_days((date.floor() as i64).div_euclid(86_400)).0;
                let start_day = last_weekday(year, 3, 0);
                let end_day = last_weekday(year, 10, 0);
                let start =
                    days_from_civil(year, 3, start_day) as f64 * 86_400.0 + 1.0 * 3600.0;
                let end = days_from_civil(year, 10, end_day) as f64 * 86_400.0 + 1.0 * 3600.0;
                date >= start && date < end
            }
            DstRule::Au => {
                // Southern hemisphere: daylight spans the year
                // boundary, so the test is outside the interval.
                let year = civil_from_days((date.floor() as i64).div_euclid(86_400)).0;
                let start_day = nth_weekday(year, 10, 0, 1);
                let end_day = nth_weekday(year, 4, 0, 1);
                let start = days_from_civil(year, 10, start_day) as f64 * 86_400.0
                    + 2.0 * 3600.0
                    - self.def.std_offset as f64;
                let end = days_from_civil(year, 4, end_day) as f64 * 86_400.0
                    + 3.0 * 3600.0
                    - self.def.dst_offset as f64;
                date >= start || date < end
            }
            DstRule::Nz => {
                let year = civil_from_days((date.floor() as i64).div_euclid(86_400)).0;
                let start_day = last_weekday(year, 9, 0);
                let end_day = nth_weekday(year, 4, 0, 1);
                let start = days_from_civil(year, 9, start_day) as f64 * 86_400.0
                    + 2.0 * 3600.0
                    - self.def.std_offset as f64;
                let end = days_from_civil(year, 4, end_day) as f64 * 86_400.0
                    + 3.0 * 3600.0
                    - self.def.dst_offset as f64;
                date >= start || date < end
            }
            DstRule::Eg => {
                let year = civil_from_days((date.floor() as i64).div_euclid(86_400)).0;
                let start_day = last_weekday(year, 4, 5);
                let end_day = last_weekday(year, 10, 4);
                let start = days_from_civil(year, 4, start_day) as f64 * 86_400.0
                    - self.def.std_offset as f64;
                let end = days_from_civil(year, 10, end_day) as f64 * 86_400.0
                    + 24.0 * 3600.0
                    - self.def.dst_offset as f64;
                date >= start && date < end
            }
        }
    }

    pub fn abbreviation(&self, date: f64) -> &'static str {
        if self.is_daylight_saving_time(date) {
            self.def.dst_abbr
        } else {
            self.def.std_abbr
        }
    }
}

// ---------------------------------------------------------------
// System zone resolution
// ---------------------------------------------------------------

static SYSTEM_ZONE: std::sync::Mutex<Option<NSTimeZone>> = std::sync::Mutex::new(None);

/// Serializes tests that mutate the zone environment.
#[cfg(test)]
pub(crate) static TZ_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A plain zone path: `/`-separated segments of
/// `[A-Za-z0-9._+-]`, no leading `/`, no backslash, no `.` or
/// `..` segment. Anything else is not a zone name we follow.
pub(crate) fn is_plain_zone_path(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') {
        return false;
    }
    name.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
    })
}

/// Parse a GMT-offset form: `GMT`, `GMT+5`, `GMT+05`,
/// `GMT+05:30`, `GMT+0530` (and the `UTC` spellings).
fn parse_gmt_offset(name: &str) -> Option<i64> {
    let rest = name
        .strip_prefix("GMT")
        .or_else(|| name.strip_prefix("UTC"))?;
    if rest.is_empty() {
        return Some(0);
    }
    let (sign, digits) = match rest.strip_prefix('+') {
        Some(d) => (1i64, d),
        None => (-1i64, rest.strip_prefix('-')?),
    };
    let (hours, minutes) = match digits.split_once(':') {
        Some((h, m)) => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?),
        None if digits.len() <= 2 => (digits.parse::<i64>().ok()?, 0),
        None if digits.len() == 4 => (
            digits[..2].parse::<i64>().ok()?,
            digits[2..].parse::<i64>().ok()?,
        ),
        None => return None,
    };
    if !(0..=14).contains(&hours) || !(0..60).contains(&minutes) {
        return None;
    }
    Some(sign * (hours * 3600 + minutes * 60))
}

fn fixed_offset_zone(offset: i64) -> Option<NSTimeZone> {
    ZONES
        .iter()
        .find(|z| {
            z.rule == DstRule::None
                && z.std_offset == offset
                && (z.name == "GMT" || z.name.starts_with("Etc/") || z.name.starts_with("GMT"))
        })
        .map(|def| NSTimeZone { def: *def })
}

/// One candidate name from a host source. A leading `:` (the
/// POSIX TZ marker) is stripped. Plain paths must name a zone
/// in the table; GMT-offset forms map to a fixed zone.
pub(crate) fn zone_for_candidate(raw: &str) -> Option<NSTimeZone> {
    let name = raw.trim().strip_prefix(':').unwrap_or(raw.trim());
    if is_plain_zone_path(name) {
        if let Ok(zone) = NSTimeZone::with_name(name) {
            return Some(zone);
        }
    }
    // GMT-offset forms (GMT+05:30) carry a colon, so they are
    // tried after the plain-path lookup, not gated by it.
    parse_gmt_offset(name).and_then(fixed_offset_zone)
}

/// The zone named by an `/etc/localtime` symlink target: the
/// part after the last `zoneinfo/`, or the target itself when
/// it is already a plain zone path.
pub(crate) fn zone_for_localtime_target(target: &str) -> Option<NSTimeZone> {
    let candidate = match target.rsplit_once("zoneinfo/") {
        Some((_, rest)) => rest,
        None => target,
    };
    zone_for_candidate(candidate)
}

/// First usable zone among the host sources, in order: the
/// bridge-provided Android zone, `TZ`, `/etc/localtime`. A
/// source holding an unusable name is skipped; when no source
/// yields a zone the result is `None` and the caller keeps
/// the previous zone.
pub(crate) fn resolve_from_sources(
    bridge_zone: Option<&str>,
    tz_env: Option<&str>,
    localtime_target: Option<&str>,
) -> Option<NSTimeZone> {
    bridge_zone
        .and_then(zone_for_candidate)
        .or_else(|| tz_env.and_then(zone_for_candidate))
        .or_else(|| localtime_target.and_then(zone_for_localtime_target))
}

fn resolve_from_host() -> Option<NSTimeZone> {
    let bridge = std::env::var("IOS_RUNTIME_TIME_ZONE").ok();
    let tz = std::env::var("TZ").ok();
    let localtime = std::fs::read_link("/etc/localtime")
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    resolve_from_sources(
        bridge.as_deref(),
        tz.as_deref(),
        localtime.as_deref(),
    )
}

// ---------------------------------------------------------------
// NSLocale
// ---------------------------------------------------------------

/// A locale: language and region, with currency and separators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NSLocale {
    pub language_code: String,
    pub region_code: String,
}

impl NSLocale {
    pub fn current() -> Self {
        Self {
            language_code: "en".to_string(),
            region_code: "US".to_string(),
        }
    }

    /// Parse `ll` or `ll_CC` (`en`, `en_US`, `de_DE`).
    pub fn with_identifier(identifier: &str) -> Result<Self, LocaleError> {
        let mut parts = identifier.split(['_', '-']);
        let language = parts.next().unwrap_or("");
        if language.len() != 2 || !language.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(LocaleError::UnknownLocale(identifier.to_string()));
        }
        let region = parts.next().unwrap_or("US");
        if region.len() != 2 || !region.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(LocaleError::UnknownLocale(identifier.to_string()));
        }
        Ok(Self {
            language_code: language.to_string(),
            region_code: region.to_string(),
        })
    }

    pub fn identifier(&self) -> String {
        format!("{}_{}", self.language_code, self.region_code)
    }

    pub fn currency_code(&self) -> &'static str {
        match self.region_code.as_str() {
            "US" => "USD",
            "GB" => "GBP",
            "DE" | "FR" | "IT" | "ES" | "NL" => "EUR",
            "JP" => "JPY",
            "IN" => "INR",
            "CN" => "CNY",
            "KR" => "KRW",
            _ => "USD",
        }
    }

    pub fn currency_symbol(&self) -> &'static str {
        match self.currency_code() {
            "USD" => "$",
            "GBP" => "£",
            "EUR" => "€",
            "JPY" | "CNY" => "¥",
            "INR" => "₹",
            "KRW" => "₩",
            _ => "$",
        }
    }

    pub fn decimal_separator(&self) -> &'static str {
        match self.language_code.as_str() {
            "de" | "fr" | "it" | "es" | "nl" => ",",
            _ => ".",
        }
    }

    pub fn grouping_separator(&self) -> &'static str {
        match self.language_code.as_str() {
            "de" | "fr" | "it" | "es" | "nl" => ".",
            _ => ",",
        }
    }
}

// ---------------------------------------------------------------
// NSUnit / NSMeasurement
// ---------------------------------------------------------------

/// What a unit measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitDimension {
    Length,
    Mass,
    Temperature,
}

/// A unit of measurement. Base units are meters, grams, and
/// degrees Celsius; every other unit converts through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NSUnit {
    Meter,
    Kilometer,
    Centimeter,
    Mile,
    Foot,
    Inch,
    Yard,
    Gram,
    Kilogram,
    Pound,
    Ounce,
    Celsius,
    Fahrenheit,
    Kelvin,
}

impl NSUnit {
    pub fn dimension(&self) -> UnitDimension {
        match self {
            Self::Meter
            | Self::Kilometer
            | Self::Centimeter
            | Self::Mile
            | Self::Foot
            | Self::Inch
            | Self::Yard => UnitDimension::Length,
            Self::Gram | Self::Kilogram | Self::Pound | Self::Ounce => UnitDimension::Mass,
            Self::Celsius | Self::Fahrenheit | Self::Kelvin => UnitDimension::Temperature,
        }
    }

    pub fn symbol(&self) -> &'static str {
        match self {
            Self::Meter => "m",
            Self::Kilometer => "km",
            Self::Centimeter => "cm",
            Self::Mile => "mi",
            Self::Foot => "ft",
            Self::Inch => "in",
            Self::Yard => "yd",
            Self::Gram => "g",
            Self::Kilogram => "kg",
            Self::Pound => "lb",
            Self::Ounce => "oz",
            Self::Celsius => "°C",
            Self::Fahrenheit => "°F",
            Self::Kelvin => "K",
        }
    }

    fn to_base(&self, value: f64) -> f64 {
        match self {
            Self::Meter => value,
            Self::Kilometer => value * 1000.0,
            Self::Centimeter => value / 100.0,
            Self::Mile => value * 1609.344,
            Self::Foot => value * 0.3048,
            Self::Inch => value * 0.0254,
            Self::Yard => value * 0.9144,
            Self::Gram => value,
            Self::Kilogram => value * 1000.0,
            Self::Pound => value * 453.59237,
            Self::Ounce => value * 28.349523125,
            Self::Celsius => value,
            Self::Fahrenheit => (value - 32.0) * 5.0 / 9.0,
            Self::Kelvin => value - 273.15,
        }
    }

    fn from_base(&self, base: f64) -> f64 {
        match self {
            Self::Meter => base,
            Self::Kilometer => base / 1000.0,
            Self::Centimeter => base * 100.0,
            Self::Mile => base / 1609.344,
            Self::Foot => base / 0.3048,
            Self::Inch => base / 0.0254,
            Self::Yard => base / 0.9144,
            Self::Gram => base,
            Self::Kilogram => base / 1000.0,
            Self::Pound => base / 453.59237,
            Self::Ounce => base / 28.349523125,
            Self::Celsius => base,
            Self::Fahrenheit => base * 9.0 / 5.0 + 32.0,
            Self::Kelvin => base + 273.15,
        }
    }
}

/// A value with a unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NSMeasurement {
    pub value: f64,
    pub unit: NSUnit,
}

impl NSMeasurement {
    pub fn new(value: f64, unit: NSUnit) -> Self {
        Self { value, unit }
    }

    /// Convert to another unit of the same dimension. Crossing
    /// dimensions is a typed error.
    pub fn converted_to(&self, unit: NSUnit) -> Result<Self, LocaleError> {
        if self.unit.dimension() != unit.dimension() {
            return Err(LocaleError::DimensionMismatch {
                from: self.unit.symbol().to_string(),
                to: unit.symbol().to_string(),
            });
        }
        Ok(Self {
            value: unit.from_base(self.unit.to_base(self.value)),
            unit,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i64, m: u32, d: u32, h: u32, min: u32, s: u32) -> f64 {
        NSCalendar::gregorian()
            .date_from_components(NSDateComponents {
                year: y,
                month: m,
                day: d,
                hour: h,
                minute: min,
                second: s,
                weekday: 0,
            })
            .unwrap()
    }

    #[test]
    fn calendar_components_round_trip() {
        let cal = NSCalendar::gregorian();
        let d = date(2026, 11, 30, 12, 34, 56);
        let c = cal.components(d);
        assert_eq!((c.year, c.month, c.day), (2026, 11, 30));
        assert_eq!((c.hour, c.minute, c.second), (12, 34, 56));
        assert_eq!(c.weekday, 1); // 2026-11-30 is a Monday
        assert_eq!(cal.date_from_components(c).unwrap(), d);
    }

    #[test]
    fn calendar_add_and_month_lengths() {
        let cal = NSCalendar::gregorian();
        let d = date(2026, 11, 30, 0, 0, 0);
        let plus_21 = cal.date_by_adding(d, 21, 0, 0);
        let c = cal.components(plus_21);
        assert_eq!((c.year, c.month, c.day), (2026, 12, 21));
        assert_eq!(cal.days_in_month(2026, 2), 28);
        assert_eq!(cal.days_in_month(2024, 2), 29);
        assert!(cal.is_leap_year(2024));
        assert!(!cal.is_leap_year(2026));
        assert_eq!(cal.weekday_of(date(1970, 1, 1, 0, 0, 0)), 4);
        assert_eq!(cal.start_of_day(date(2026, 11, 30, 12, 0, 0)), d);
    }

    #[test]
    fn calendar_rejects_bad_components() {
        let cal = NSCalendar::gregorian();
        let bad = NSDateComponents {
            year: 2026,
            month: 2,
            day: 30,
            ..Default::default()
        };
        assert!(cal.date_from_components(bad).is_err());
        let bad = NSDateComponents {
            year: 2026,
            month: 13,
            day: 1,
            ..Default::default()
        };
        assert!(cal.date_from_components(bad).is_err());
    }

    #[test]
    fn new_york_dst_transitions() {
        let tz = NSTimeZone::with_name("America/New_York").unwrap();
        // July is daylight time, January is standard.
        assert_eq!(tz.seconds_from_gmt(date(2026, 7, 1, 12, 0, 0)), -4 * 3600);
        assert_eq!(tz.seconds_from_gmt(date(2026, 1, 1, 12, 0, 0)), -5 * 3600);
        assert_eq!(tz.abbreviation(date(2026, 7, 1, 12, 0, 0)), "EDT");
        assert_eq!(tz.abbreviation(date(2026, 1, 1, 12, 0, 0)), "EST");
        // DST 2026 starts the second Sunday of March (Mar 8) and
        // ends the first Sunday of November (Nov 1).
        assert!(!tz.is_daylight_saving_time(date(2026, 3, 8, 6, 59, 0)));
        assert!(tz.is_daylight_saving_time(date(2026, 3, 8, 7, 0, 0)));
        assert!(tz.is_daylight_saving_time(date(2026, 11, 1, 5, 59, 0)));
        assert!(!tz.is_daylight_saving_time(date(2026, 11, 1, 6, 0, 0)));
    }

    #[test]
    fn london_and_kolkata_zones() {
        let london = NSTimeZone::with_name("Europe/London").unwrap();
        assert_eq!(london.seconds_from_gmt(date(2026, 7, 1, 12, 0, 0)), 3600);
        assert_eq!(london.seconds_from_gmt(date(2026, 1, 1, 12, 0, 0)), 0);
        assert_eq!(london.abbreviation(date(2026, 7, 1, 12, 0, 0)), "BST");
        let kolkata = NSTimeZone::with_name("Asia/Kolkata").unwrap();
        assert_eq!(
            kolkata.seconds_from_gmt(date(2026, 7, 1, 12, 0, 0)),
            5 * 3600 + 1800
        );
        assert!(!kolkata.is_daylight_saving_time(date(2026, 7, 1, 12, 0, 0)));
        assert!(NSTimeZone::with_name("Mars/Olympus").is_err());
    }


    #[test]
    fn berlin_winter_and_summer_offsets() {
        let berlin = NSTimeZone::with_name("Europe/Berlin").unwrap();
        assert_eq!(berlin.seconds_from_gmt(date(2026, 1, 15, 12, 0, 0)), 3600);
        assert_eq!(berlin.seconds_from_gmt(date(2026, 7, 15, 12, 0, 0)), 2 * 3600);
        assert_eq!(berlin.abbreviation(date(2026, 1, 15, 12, 0, 0)), "CET");
        assert_eq!(berlin.abbreviation(date(2026, 7, 15, 12, 0, 0)), "CEST");
    }

    #[test]
    fn sydney_southern_dst() {
        let sydney = NSTimeZone::with_name("Australia/Sydney").unwrap();
        // January is daylight (AEDT, +11), July is standard (+10).
        assert_eq!(sydney.seconds_from_gmt(date(2026, 1, 15, 12, 0, 0)), 11 * 3600);
        assert_eq!(sydney.seconds_from_gmt(date(2026, 7, 15, 12, 0, 0)), 10 * 3600);
        // DST 2026 ends Sun Apr 5 03:00 AEDT (= Apr 4 16:00 UTC)
        // and starts Sun Oct 4 02:00 AEST (= Oct 3 16:00 UTC).
        assert!(sydney.is_daylight_saving_time(date(2026, 4, 4, 15, 59, 0)));
        assert!(!sydney.is_daylight_saving_time(date(2026, 4, 4, 16, 0, 0)));
        assert!(!sydney.is_daylight_saving_time(date(2026, 10, 3, 15, 59, 0)));
        assert!(sydney.is_daylight_saving_time(date(2026, 10, 3, 16, 0, 0)));
        let auckland = NSTimeZone::with_name("Pacific/Auckland").unwrap();
        assert_eq!(auckland.seconds_from_gmt(date(2026, 1, 15, 12, 0, 0)), 13 * 3600);
        assert_eq!(auckland.seconds_from_gmt(date(2026, 7, 15, 12, 0, 0)), 12 * 3600);
    }

    #[test]
    fn expanded_zone_table_offsets() {
        let cases = [
            ("America/Chicago", -6 * 3600, -5 * 3600),
            ("America/Denver", -7 * 3600, -6 * 3600),
            ("America/Sao_Paulo", -3 * 3600, -3 * 3600),
            ("America/Mexico_City", -6 * 3600, -6 * 3600),
            ("Europe/Moscow", 3 * 3600, 3 * 3600),
            ("Asia/Dubai", 4 * 3600, 4 * 3600),
            ("Asia/Shanghai", 8 * 3600, 8 * 3600),
            ("Asia/Singapore", 8 * 3600, 8 * 3600),
            ("Asia/Seoul", 9 * 3600, 9 * 3600),
            ("Asia/Karachi", 5 * 3600, 5 * 3600),
            ("Asia/Dhaka", 6 * 3600, 6 * 3600),
            ("Asia/Bangkok", 7 * 3600, 7 * 3600),
            ("Asia/Jakarta", 7 * 3600, 7 * 3600),
            ("Africa/Cairo", 2 * 3600, 3 * 3600),
        ];
        for (name, winter, summer) in cases {
            let zone = NSTimeZone::with_name(name).unwrap();
            assert_eq!(zone.seconds_from_gmt(date(2026, 1, 15, 12, 0, 0)), winter, "{name} winter");
            assert_eq!(zone.seconds_from_gmt(date(2026, 7, 15, 12, 0, 0)), summer, "{name} summer");
        }
    }

    #[test]
    fn resolution_order_and_validation() {
        // Bridge zone wins over TZ and localtime.
        let zone = resolve_from_sources(
            Some("Asia/Kolkata"),
            Some("America/New_York"),
            Some("/usr/share/zoneinfo/Europe/London"),
        )
        .unwrap();
        assert_eq!(zone.name(), "Asia/Kolkata");
        // TZ wins over localtime.
        let zone = resolve_from_sources(None, Some("America/New_York"), Some("Europe/London"))
            .unwrap();
        assert_eq!(zone.name(), "America/New_York");
        // Localtime target: zoneinfo prefix stripped.
        let zone = resolve_from_sources(None, None, Some("../usr/share/zoneinfo/Asia/Tokyo"))
            .unwrap();
        assert_eq!(zone.name(), "Asia/Tokyo");
        // A leading POSIX colon is stripped.
        let zone = resolve_from_sources(None, Some(":Europe/Berlin"), None).unwrap();
        assert_eq!(zone.name(), "Europe/Berlin");
        // GMT-offset forms resolve to fixed zones.
        let zone = resolve_from_sources(None, Some("GMT+05:30"), None).unwrap();
        assert_eq!(zone.seconds_from_gmt(0.0), 5 * 3600 + 1800);
        let zone = resolve_from_sources(None, Some("Etc/GMT-5"), None).unwrap();
        assert_eq!(zone.seconds_from_gmt(0.0), 5 * 3600);
    }

    #[test]
    fn resolution_rejects_bad_names() {
        for bad in [
            "../etc/passwd",
            "Asia/../Europe/London",
            "/Asia/Kolkata",
            "Asia\\Kolkata",
            "Asia//Kolkata",
            "Mars/Olympus",
            "EST5EDT,M3.2.0/2,M11.1.0",
            "",
        ] {
            assert!(zone_for_candidate(bad).is_none(), "{bad:?} must not resolve");
            assert!(resolve_from_sources(Some(bad), None, None).is_none());
        }
        // An unusable bridge name falls through to a usable TZ.
        let zone = resolve_from_sources(Some("Mars/Olympus"), Some("Asia/Tokyo"), None).unwrap();
        assert_eq!(zone.name(), "Asia/Tokyo");
        // No usable source at all: None, caller keeps previous.
        assert!(resolve_from_sources(Some("../x"), Some("Nope/Zone"), Some("/etc/passwd")).is_none());
    }

    #[test]
    fn system_zone_follows_env_and_reset_keeps_previous() {
        let _guard = TZ_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved_bridge = std::env::var("IOS_RUNTIME_TIME_ZONE").ok();
        let saved_tz = std::env::var("TZ").ok();
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "Asia/Kolkata");
        std::env::remove_var("TZ");
        let zone = NSTimeZone::reset_system_time_zone();
        assert_eq!(zone.name(), "Asia/Kolkata");
        assert_eq!(NSTimeZone::system_time_zone().name(), "Asia/Kolkata");
        assert_eq!(NSTimeZone::local_time_zone().name(), "Asia/Kolkata");
        // A changed env is picked up only on reset.
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "Europe/Berlin");
        assert_eq!(NSTimeZone::system_time_zone().name(), "Asia/Kolkata");
        assert_eq!(NSTimeZone::reset_system_time_zone().name(), "Europe/Berlin");
        // An unusable name leaves the previous zone untouched.
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "../etc/passwd");
        assert_eq!(NSTimeZone::reset_system_time_zone().name(), "Europe/Berlin");
        match saved_bridge {
            Some(v) => std::env::set_var("IOS_RUNTIME_TIME_ZONE", v),
            None => std::env::remove_var("IOS_RUNTIME_TIME_ZONE"),
        }
        match saved_tz {
            Some(v) => std::env::set_var("TZ", v),
            None => std::env::remove_var("TZ"),
        }
        NSTimeZone::reset_system_time_zone();
    }

    #[test]
    fn locale_currency_and_separators() {
        let us = NSLocale::with_identifier("en_US").unwrap();
        assert_eq!(us.currency_code(), "USD");
        assert_eq!(us.currency_symbol(), "$");
        assert_eq!(us.decimal_separator(), ".");
        assert_eq!(us.grouping_separator(), ",");
        let de = NSLocale::with_identifier("de_DE").unwrap();
        assert_eq!(de.currency_code(), "EUR");
        assert_eq!(de.currency_symbol(), "€");
        assert_eq!(de.decimal_separator(), ",");
        assert_eq!(de.grouping_separator(), ".");
        let jp = NSLocale::with_identifier("ja_JP").unwrap();
        assert_eq!(jp.currency_code(), "JPY");
        assert_eq!(jp.currency_symbol(), "¥");
        let inr = NSLocale::with_identifier("en_IN").unwrap();
        assert_eq!(inr.currency_code(), "INR");
        assert_eq!(inr.currency_symbol(), "₹");
        assert!(NSLocale::with_identifier("english").is_err());
        assert!(NSLocale::with_identifier("en_us").is_err());
    }

    #[test]
    fn measurement_conversions() {
        let m = NSMeasurement::new(1.0, NSUnit::Kilometer);
        let miles = m.converted_to(NSUnit::Mile).unwrap();
        assert!((miles.value - 0.621371).abs() < 0.0001);
        let back = miles.converted_to(NSUnit::Meter).unwrap();
        assert!((back.value - 1000.0).abs() < 0.01);
        let kg = NSMeasurement::new(2.0, NSUnit::Kilogram);
        let lb = kg.converted_to(NSUnit::Pound).unwrap();
        assert!((lb.value - 4.40925).abs() < 0.0001);
        let c = NSMeasurement::new(100.0, NSUnit::Celsius);
        let f = c.converted_to(NSUnit::Fahrenheit).unwrap();
        assert!((f.value - 212.0).abs() < 0.01);
        let k = c.converted_to(NSUnit::Kelvin).unwrap();
        assert!((k.value - 373.15).abs() < 0.01);
        let f2 = NSMeasurement::new(32.0, NSUnit::Fahrenheit);
        assert!((f2.converted_to(NSUnit::Celsius).unwrap().value).abs() < 0.01);
        assert!(m.converted_to(NSUnit::Gram).is_err());
        assert!(m.converted_to(NSUnit::Celsius).is_err());
    }
}
