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

    pub fn local_time_zone() -> Self {
        Self {
            def: ZONES[0],
        }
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
