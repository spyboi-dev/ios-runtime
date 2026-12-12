//! Fixed-month calendar arithmetic for NSCalendar.
//!
//! Identifier-aware conversion between absolute day numbers
//! (days since 1970-01-01, the same day count the Gregorian
//! civil helpers in `wave1` use) and (year, month, day) in
//! each fixed-month calendar family member: Islamic civil and
//! tabular, Coptic, Ethiopic (Amete Mihret), Ethiopic Amete
//! Alem, Persian, and Indian. Rules follow
//! `docs/reference/swift-foundation-calendars.md` (the
//! swift-foundation fixed-month oracle): month lengths, leap
//! cycles, epochs, eras, and the quarter-4 placement of the
//! 13th Coptic/Ethiopic month.
//!
//! Years are astronomical internally (year 0 exists, year -1
//! precedes it); era/display-year mapping happens at the
//! component boundary in `era_and_year` / `astro_year`.
//!
//! Named follow-ons, not faked here: `.islamic` moon months
//! (Duffett-Smith new-moon model) and the Umm al-Qura KACST
//! table both resolve to civil arithmetic through a typed,
//! recorded fallback (`CalendarKind::IslamicCivilFallback`),
//! and the Persian 78-year correction table (1502-2987) is
//! not applied — the 33-year cycle runs throughout. Unknown
//! identifiers resolve to `CalendarKind::UnknownFallback`,
//! which computes with Gregorian arithmetic but is never
//! reported as the Gregorian calendar.

/// Which calendar arithmetic an NSCalendar identifier maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarKind {
    Gregorian,
    IslamicCivil,
    IslamicTabular,
    Coptic,
    Ethiopic,
    EthiopicAmeteAlem,
    Persian,
    Indian,
    /// `.islamic` (astronomical) and `.islamicUmmAlQura`:
    /// civil arithmetic until the moon model / KACST table
    /// land. The payload names the requested identifier.
    IslamicCivilFallback(&'static str),
    /// Any other identifier (buddhist, chinese, hebrew, ...):
    /// Gregorian arithmetic, recorded as a fallback rather
    /// than silently claiming the requested calendar.
    UnknownFallback,
}

/// Resolve an NSCalendar identifier to its arithmetic.
/// Accepts both Apple raw values (`islamicCivil`,
/// `islamicTabular`, `islamicUmmAlQura`, `ethiopicAmeteAlem`)
/// and ICU spellings (`islamic-civil`, `islamic-tbla`,
/// `islamic-umalqura`, `ethiopic-amete-alem`).
pub fn kind_for_identifier(identifier: &str) -> CalendarKind {
    let normalized: String = identifier
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match normalized.as_str() {
        "gregorian" => CalendarKind::Gregorian,
        "islamiccivil" => CalendarKind::IslamicCivil,
        "islamictabular" | "islamictbla" => CalendarKind::IslamicTabular,
        "islamic" => CalendarKind::IslamicCivilFallback("islamic"),
        "islamicummalqura" | "islamicumalqura" => {
            CalendarKind::IslamicCivilFallback("islamicUmmAlQura")
        }
        "coptic" => CalendarKind::Coptic,
        "ethiopic" => CalendarKind::Ethiopic,
        "ethiopicametealem" => CalendarKind::EthiopicAmeteAlem,
        "persian" => CalendarKind::Persian,
        "indian" => CalendarKind::Indian,
        _ => CalendarKind::UnknownFallback,
    }
}

/// The recorded fallback note for kinds that do not implement
/// their named calendar yet; `None` for exact arithmetic.
pub fn fallback_note(kind: CalendarKind) -> Option<&'static str> {
    match kind {
        CalendarKind::IslamicCivilFallback("islamic") => {
            Some("islamic moon months not implemented; civil arithmetic used")
        }
        CalendarKind::IslamicCivilFallback(_) => {
            Some("Umm al-Qura KACST table not implemented; civil arithmetic used")
        }
        CalendarKind::UnknownFallback => {
            Some("calendar not implemented; Gregorian arithmetic used")
        }
        _ => None,
    }
}

/// The arithmetic actually used for day conversion: fallbacks
/// resolve to their stand-in calendar.
fn arithmetic(kind: CalendarKind) -> CalendarKind {
    match kind {
        CalendarKind::IslamicCivilFallback(_) => CalendarKind::IslamicCivil,
        CalendarKind::UnknownFallback => CalendarKind::Gregorian,
        other => other,
    }
}

pub fn months_per_year(kind: CalendarKind) -> i64 {
    match arithmetic(kind) {
        CalendarKind::Coptic | CalendarKind::Ethiopic | CalendarKind::EthiopicAmeteAlem => 13,
        _ => 12,
    }
}

/// Two-era calendars count era 1 forward from year 1 and era 0
/// backward (era 0 year 1 is astronomical year 0). Single-era
/// calendars report era 0 with the astronomical year as-is.
fn two_era(kind: CalendarKind) -> bool {
    matches!(
        arithmetic(kind),
        CalendarKind::Gregorian | CalendarKind::Coptic | CalendarKind::Ethiopic
    )
}

/// (era, display year) for an astronomical year.
pub fn era_and_year(kind: CalendarKind, astro_year: i64) -> (i64, i64) {
    if two_era(kind) {
        if astro_year >= 1 {
            (1, astro_year)
        } else {
            (0, 1 - astro_year)
        }
    } else {
        (0, astro_year)
    }
}

/// Astronomical year for a component (era, display year) pair.
/// Single-era calendars ignore the era value: the year field
/// already carries the astronomical year.
pub fn astro_year(kind: CalendarKind, era: Option<i64>, display_year: i64) -> i64 {
    if two_era(kind) && era == Some(0) {
        1 - display_year
    } else {
        display_year
    }
}

/// Number of eras: 2 for two-era calendars, 1 otherwise.
pub fn era_count(kind: CalendarKind) -> u64 {
    if two_era(kind) {
        2
    } else {
        1
    }
}

/// Quarter of a month; the 13th Coptic/Ethiopic month falls
/// in quarter 4.
pub fn quarter_of_month(month: i64) -> i64 {
    ((month - 1) / 3 + 1).min(4)
}

fn gregorian_leap(year: i64) -> bool {
    (year.rem_euclid(4) == 0 && year.rem_euclid(100) != 0) || year.rem_euclid(400) == 0
}

/// Leap years in the Gregorian years [1, year).
fn gregorian_leaps_before(year: i64) -> i64 {
    (year - 1).div_euclid(4) - (year - 1).div_euclid(100) + (year - 1).div_euclid(400)
}

const ISLAMIC_LEAP_RESIDUES: [i64; 11] = [2, 5, 7, 10, 13, 16, 18, 21, 24, 26, 29];
const PERSIAN_LEAP_RESIDUES: [i64; 8] = [1, 5, 9, 13, 17, 22, 26, 30];

pub fn is_leap_year(kind: CalendarKind, astro_year: i64) -> bool {
    match arithmetic(kind) {
        CalendarKind::Gregorian => gregorian_leap(astro_year),
        // The 6th epagomenal day is added in the year before
        // the Julian leap day, i.e. years congruent to 3 mod 4.
        CalendarKind::Coptic | CalendarKind::Ethiopic | CalendarKind::EthiopicAmeteAlem => {
            astro_year.rem_euclid(4) == 3
        }
        CalendarKind::IslamicCivil | CalendarKind::IslamicTabular => {
            ISLAMIC_LEAP_RESIDUES.contains(&astro_year.rem_euclid(30))
        }
        CalendarKind::Persian => PERSIAN_LEAP_RESIDUES.contains(&astro_year.rem_euclid(33)),
        CalendarKind::Indian => gregorian_leap(astro_year + 78),
        CalendarKind::IslamicCivilFallback(_) | CalendarKind::UnknownFallback => unreachable!(),
    }
}

pub fn days_in_month(kind: CalendarKind, astro_year: i64, month: u32) -> u32 {
    match arithmetic(kind) {
        CalendarKind::Gregorian => match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if gregorian_leap(astro_year) {
                    29
                } else {
                    28
                }
            }
            _ => 30,
        },
        CalendarKind::Coptic | CalendarKind::Ethiopic | CalendarKind::EthiopicAmeteAlem => {
            match month {
                1..=12 => 30,
                13 => {
                    if is_leap_year(kind, astro_year) {
                        6
                    } else {
                        5
                    }
                }
                _ => 30,
            }
        }
        CalendarKind::IslamicCivil | CalendarKind::IslamicTabular => match month {
            12 => {
                if is_leap_year(kind, astro_year) {
                    30
                } else {
                    29
                }
            }
            m if m % 2 == 1 => 30,
            _ => 29,
        },
        CalendarKind::Persian => match month {
            1..=6 => 31,
            7..=11 => 30,
            12 => {
                if is_leap_year(kind, astro_year) {
                    30
                } else {
                    29
                }
            }
            _ => 30,
        },
        CalendarKind::Indian => match month {
            1 => {
                if is_leap_year(kind, astro_year) {
                    31
                } else {
                    30
                }
            }
            2..=6 => 31,
            _ => 30,
        },
        CalendarKind::IslamicCivilFallback(_) | CalendarKind::UnknownFallback => unreachable!(),
    }
}

pub fn days_in_year(kind: CalendarKind, astro_year: i64) -> i64 {
    let months = months_per_year(kind) as u32;
    (1..=months).map(|m| days_in_month(kind, astro_year, m) as i64).sum()
}

/// Day number (days since 1970-01-01) of a Julian-calendar
/// date, via Julian Day Number. The Coptic and Ethiopic
/// epochs are stated in Julian dates; converting through the
/// day count keeps the Gregorian equivalent exact instead of
/// hand-shifted (Julian 29 Aug 284 is Gregorian 29 Aug 284;
/// Julian 29 Aug 8 is Gregorian 27 Aug 8).
pub fn days_from_julian(year: i64, month: u32, day: u32) -> i64 {
    let a = (14 - month as i64).div_euclid(12);
    let y = year + 4800 - a;
    let m = month as i64 + 12 * a - 3;
    let jdn = day as i64 + (153 * m + 2).div_euclid(5) + 365 * y + y.div_euclid(4) - 32083;
    jdn - 2_440_588
}

/// Day number of year 1, month 1, day 1.
pub fn epoch_day(kind: CalendarKind) -> i64 {
    match arithmetic(kind) {
        CalendarKind::Gregorian => crate::wave1::days_from_civil(1, 1, 1),
        CalendarKind::IslamicCivil => crate::wave1::days_from_civil(622, 7, 19),
        CalendarKind::IslamicTabular => crate::wave1::days_from_civil(622, 7, 18),
        CalendarKind::Coptic => days_from_julian(284, 8, 29),
        CalendarKind::Ethiopic => days_from_julian(8, 8, 29),
        // Amete Alem year 1 starts 5500 years before Amete
        // Mihret year 1.
        CalendarKind::EthiopicAmeteAlem => {
            days_from_julian(8, 8, 29) - days_before_year(CalendarKind::Ethiopic, 5501)
        }
        CalendarKind::Persian => crate::wave1::days_from_civil(622, 3, 21),
        CalendarKind::Indian => crate::wave1::days_from_civil(79, 3, 22),
        CalendarKind::IslamicCivilFallback(_) | CalendarKind::UnknownFallback => unreachable!(),
    }
}

/// Days from year 1 month 1 day 1 to the start of
/// `astro_year` (negative before year 1).
pub fn days_before_year(kind: CalendarKind, astro_year: i64) -> i64 {
    match arithmetic(kind) {
        CalendarKind::Gregorian => {
            crate::wave1::days_from_civil(astro_year, 1, 1) - epoch_day(kind)
        }
        // Leap years are 3 mod 4, so the leaps before year Y
        // number floor(Y / 4) in euclid terms for every Y.
        CalendarKind::Coptic | CalendarKind::Ethiopic | CalendarKind::EthiopicAmeteAlem => {
            365 * (astro_year - 1) + astro_year.div_euclid(4)
        }
        CalendarKind::IslamicCivil | CalendarKind::IslamicTabular => {
            let elapsed = astro_year - 1;
            let cycles = elapsed.div_euclid(30);
            let rest = elapsed.rem_euclid(30);
            let leaps = cycles * 11
                + ISLAMIC_LEAP_RESIDUES.iter().filter(|r| **r <= rest).count() as i64;
            354 * elapsed + leaps
        }
        CalendarKind::Persian => {
            let elapsed = astro_year - 1;
            let cycles = elapsed.div_euclid(33);
            let rest = elapsed.rem_euclid(33);
            let leaps = cycles * 8
                + PERSIAN_LEAP_RESIDUES.iter().filter(|r| **r <= rest).count() as i64;
            365 * elapsed + leaps
        }
        // Leap when the Gregorian year 78 later leaps, so the
        // leaps before year Y are the Gregorian leaps in
        // [79, Y + 78).
        CalendarKind::Indian => {
            365 * (astro_year - 1) + gregorian_leaps_before(astro_year + 78)
                - gregorian_leaps_before(79)
        }
        CalendarKind::IslamicCivilFallback(_) | CalendarKind::UnknownFallback => unreachable!(),
    }
}

pub fn year_start_day(kind: CalendarKind, astro_year: i64) -> i64 {
    epoch_day(kind) + days_before_year(kind, astro_year)
}

/// Day number of the first day of a month. The month is
/// normalized into the year (month 13 of a 12-month calendar
/// rolls into the next year, month 0 into the previous).
pub fn month_start_day(kind: CalendarKind, astro_year: i64, month: i64) -> i64 {
    let per_year = months_per_year(kind);
    let total = astro_year * per_year + (month - 1);
    let year = total.div_euclid(per_year);
    let month = (total.rem_euclid(per_year) + 1) as u32;
    let mut days = year_start_day(kind, year);
    for m in 1..month {
        days += days_in_month(kind, year, m) as i64;
    }
    days
}

/// Day number of a calendar date; month and day overflow
/// leniently, matching the existing Gregorian path.
pub fn days_from_ymd(kind: CalendarKind, astro_year: i64, month: i64, day: i64) -> i64 {
    month_start_day(kind, astro_year, month) + (day - 1)
}

/// (astronomical year, month, day) for a day number.
pub fn ymd_from_days(kind: CalendarKind, days: i64) -> (i64, u32, u32) {
    if arithmetic(kind) == CalendarKind::Gregorian {
        return crate::wave1::civil_from_days(days);
    }
    let rel = days - epoch_day(kind);
    let approx_year_len = match arithmetic(kind) {
        CalendarKind::IslamicCivil | CalendarKind::IslamicTabular => 354,
        _ => 365,
    };
    let mut year = rel.div_euclid(approx_year_len) + 1;
    while days_before_year(kind, year) > rel {
        year -= 1;
    }
    while days_before_year(kind, year + 1) <= rel {
        year += 1;
    }
    let mut day_of_year = rel - days_before_year(kind, year);
    let mut month = 1u32;
    loop {
        let len = days_in_month(kind, year, month) as i64;
        if day_of_year < len {
            break;
        }
        day_of_year -= len;
        month += 1;
    }
    (year, month, (day_of_year + 1) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wave1::{
        components_from_date, date_by_adding_unit, date_from_components, days_from_civil,
        range_of_unit, CalendarState, DateComponentsState, REFERENCE_DATE_EPOCH, UNIT_DAY,
        UNIT_ERA, UNIT_MONTH, UNIT_QUARTER, UNIT_YEAR,
    };

    fn calendar(identifier: &str) -> CalendarState {
        CalendarState {
            identifier: identifier.to_string(),
            ..CalendarState::default()
        }
    }

    /// NSDate seconds for Gregorian midnight UTC.
    fn greg_date(y: i64, m: u32, d: u32) -> f64 {
        days_from_civil(y, m, d) as f64 * 86_400.0 - REFERENCE_DATE_EPOCH
    }

    fn ymd(cal: &CalendarState, date: f64) -> (i64, i64, i64, i64) {
        let c = components_from_date(cal, date, UNIT_ERA | UNIT_YEAR | UNIT_MONTH | UNIT_DAY);
        (
            c.era.unwrap(),
            c.year.unwrap(),
            c.month.unwrap(),
            c.day.unwrap(),
        )
    }

    fn date_of(cal: &CalendarState, era: i64, y: i64, m: i64, d: i64) -> f64 {
        let mut c = DateComponentsState::default();
        c.era = Some(era);
        c.year = Some(y);
        c.month = Some(m);
        c.day = Some(d);
        date_from_components(cal, &c).unwrap()
    }

    #[test]
    fn julian_epochs_convert_by_day_count() {
        // Julian 29 Aug 284 = Gregorian 29 Aug 284 (the two
        // proleptic calendars agree that year); Julian 29 Aug 8
        // = Gregorian 27 Aug 8.
        assert_eq!(days_from_julian(284, 8, 29), days_from_civil(284, 8, 29));
        assert_eq!(days_from_julian(8, 8, 29), days_from_civil(8, 8, 27));
        assert_eq!(epoch_day(CalendarKind::Coptic), days_from_civil(284, 8, 29));
        assert_eq!(epoch_day(CalendarKind::Ethiopic), days_from_civil(8, 8, 27));
    }

    #[test]
    fn epoch_dates_map_to_year_one() {
        let cases: [(&str, (i64, u32, u32), i64); 7] = [
            ("islamicCivil", (622, 7, 19), 0),
            ("islamicTabular", (622, 7, 18), 0),
            ("coptic", (284, 8, 29), 1),
            ("ethiopic", (8, 8, 27), 1),
            ("persian", (622, 3, 21), 0),
            ("indian", (79, 3, 22), 0),
            ("gregorian", (1, 1, 1), 1),
        ];
        for (id, (gy, gm, gd), era) in cases {
            let cal = calendar(id);
            assert_eq!(ymd(&cal, greg_date(gy, gm, gd)), (era, 1, 1, 1), "{id} epoch");
            assert_eq!(date_of(&cal, era, 1, 1, 1), greg_date(gy, gm, gd), "{id} epoch back");
        }
        // Amete Alem year 1 starts 5500 years before Mihret
        // year 1; check by day count and by the modern anchor.
        let alem = calendar("ethiopicAmeteAlem");
        let epoch = epoch_day(CalendarKind::EthiopicAmeteAlem);
        assert_eq!(ymd_from_days(CalendarKind::EthiopicAmeteAlem, epoch), (1, 1, 1));
        assert_eq!(
            epoch_day(CalendarKind::Ethiopic) - epoch,
            days_before_year(CalendarKind::Ethiopic, 5501)
        );
        assert_eq!(ymd(&alem, greg_date(2024, 9, 11)), (0, 7517, 1, 1));
    }

    #[test]
    fn modern_anchors() {
        // Gregorian 2024-03-11 = 1 Ramadan 1445 (civil);
        // tabular runs one day earlier, so it reads 2 Ramadan.
        assert_eq!(ymd(&calendar("islamicCivil"), greg_date(2024, 3, 11)), (0, 1445, 9, 1));
        assert_eq!(ymd(&calendar("islamicTabular"), greg_date(2024, 3, 11)), (0, 1445, 9, 2));
        assert_eq!(ymd(&calendar("islamicCivil"), greg_date(2024, 7, 8)), (0, 1446, 1, 1));
        // Coptic 1 Thout 1741 and Ethiopic Meskerem 1 2017
        // both fall on 2024-09-11.
        assert_eq!(ymd(&calendar("coptic"), greg_date(2024, 9, 11)), (1, 1741, 1, 1));
        assert_eq!(ymd(&calendar("ethiopic"), greg_date(2024, 9, 11)), (1, 2017, 1, 1));
        // Persian 1 Farvardin 1403 = 2024-03-20; 1403 is a
        // 33-cycle leap year, so 1404 starts 2025-03-21.
        assert_eq!(ymd(&calendar("persian"), greg_date(2024, 3, 20)), (0, 1403, 1, 1));
        assert_eq!(ymd(&calendar("persian"), greg_date(2025, 3, 20)), (0, 1403, 12, 30));
        assert_eq!(ymd(&calendar("persian"), greg_date(2025, 3, 21)), (0, 1404, 1, 1));
        // Indian Chaitra 1 1946 = 2024-03-21; 1946 leaps with
        // Gregorian 2024, so Chaitra has 31 days.
        assert_eq!(ymd(&calendar("indian"), greg_date(2024, 3, 21)), (0, 1946, 1, 1));
        assert_eq!(ymd(&calendar("indian"), greg_date(2024, 4, 20)), (0, 1946, 1, 31));
        assert_eq!(ymd(&calendar("indian"), greg_date(2024, 4, 21)), (0, 1946, 2, 1));
        assert_eq!(ymd(&calendar("indian"), greg_date(2023, 3, 22)), (0, 1945, 1, 1));
    }

    #[test]
    fn round_trips_across_leap_boundaries() {
        // (identifier, era, year) covering a leap and a common
        // year per calendar; walk every day of both years.
        let cases: [(&str, i64, i64); 7] = [
            ("islamicCivil", 0, 1445),
            ("islamicTabular", 0, 1445),
            ("coptic", 1, 1739),
            ("ethiopic", 1, 2015),
            ("ethiopicAmeteAlem", 0, 7515),
            ("persian", 0, 1403),
            ("indian", 0, 1946),
        ];
        for (id, era, leap_year) in cases {
            let cal = calendar(id);
            for year in [leap_year, leap_year + 1] {
                let start = date_of(&cal, era, year, 1, 1);
                let len = days_in_year(kind_for_identifier(id), year);
                for offset in 0..len {
                    let date = start + offset as f64 * 86_400.0;
                    let (e, y, m, d) = ymd(&cal, date);
                    assert_eq!((e, y), (era, year), "{id} day {offset} of {year}");
                    assert_eq!(date_of(&cal, e, y, m, d), date, "{id} round trip {y}-{m}-{d}");
                }
            }
        }
    }

    #[test]
    fn era_edges() {
        // Coptic: the day before the epoch is era 0 year 1,
        // month 13 day 5 (astronomical year 0 is common).
        let coptic = calendar("coptic");
        let epoch = greg_date(284, 8, 29);
        assert_eq!(ymd(&coptic, epoch - 86_400.0), (0, 1, 13, 5));
        assert_eq!(date_of(&coptic, 0, 1, 13, 5), epoch - 86_400.0);
        // Month 13 sits in quarter 4.
        let c = components_from_date(&coptic, epoch - 86_400.0, UNIT_MONTH | UNIT_QUARTER);
        assert_eq!((c.month, c.quarter), (Some(13), Some(4)));
        // Single-era calendars keep era 0 below year 1, with
        // the astronomical year carried in the year field.
        let persian = calendar("persian");
        let p_epoch = greg_date(622, 3, 21);
        assert_eq!(ymd(&persian, p_epoch - 86_400.0), (0, 0, 12, 29));
        assert_eq!(date_of(&persian, 0, 0, 12, 29), p_epoch - 86_400.0);
        let islamic = calendar("islamicCivil");
        assert_eq!(ymd(&islamic, greg_date(622, 7, 19) - 86_400.0), (0, 0, 12, 29));
    }

    #[test]
    fn adding_months_and_years_across_leap_months() {
        // Coptic leap year 1739: month 12 day 30 + 1 month
        // lands on month 13 day 6; + 1 more month crosses
        // into 1740 month 1.
        let coptic = calendar("coptic");
        let d = date_of(&coptic, 1, 1739, 12, 30);
        let plus1 = date_by_adding_unit(&coptic, d, UNIT_MONTH, 1);
        assert_eq!(ymd(&coptic, plus1), (1, 1739, 13, 6));
        let plus2 = date_by_adding_unit(&coptic, plus1, UNIT_MONTH, 1);
        assert_eq!(ymd(&coptic, plus2), (1, 1740, 1, 6));
        // Adding a year to month 13 day 6 clamps to day 5 in
        // the common year 1740.
        let leap_day = date_of(&coptic, 1, 1739, 13, 6);
        assert_eq!(
            ymd(&coptic, date_by_adding_unit(&coptic, leap_day, UNIT_YEAR, 1)),
            (1, 1740, 13, 5)
        );
        // Islamic leap year 1445 (month 12 has 30 days) vs
        // common 1446 (29): month 11 day 30 + 1 month.
        let islamic = calendar("islamicCivil");
        let d = date_of(&islamic, 0, 1445, 11, 30);
        assert_eq!(ymd(&islamic, date_by_adding_unit(&islamic, d, UNIT_MONTH, 1)), (0, 1445, 12, 30));
        let d = date_of(&islamic, 0, 1446, 11, 30);
        assert_eq!(ymd(&islamic, date_by_adding_unit(&islamic, d, UNIT_MONTH, 1)), (0, 1446, 12, 29));
        // Persian: Esfand 30 exists only in leap 1403.
        let persian = calendar("persian");
        let d = date_of(&persian, 0, 1403, 11, 30);
        assert_eq!(ymd(&persian, date_by_adding_unit(&persian, d, UNIT_MONTH, 1)), (0, 1403, 12, 30));
        let d = date_of(&persian, 0, 1404, 11, 30);
        assert_eq!(ymd(&persian, date_by_adding_unit(&persian, d, UNIT_MONTH, 1)), (0, 1404, 12, 29));
    }

    #[test]
    fn ranges_follow_the_calendar() {
        let coptic = calendar("coptic");
        let leap = date_of(&coptic, 1, 1739, 13, 1);
        assert_eq!(range_of_unit(&coptic, leap, UNIT_MONTH, UNIT_YEAR), (1, 13));
        assert_eq!(range_of_unit(&coptic, leap, UNIT_DAY, UNIT_MONTH), (1, 6));
        assert_eq!(range_of_unit(&coptic, leap, UNIT_DAY, UNIT_YEAR), (1, 366));
        let common = date_of(&coptic, 1, 1740, 13, 1);
        assert_eq!(range_of_unit(&coptic, common, UNIT_DAY, UNIT_MONTH), (1, 5));
        assert_eq!(range_of_unit(&coptic, common, UNIT_DAY, UNIT_YEAR), (1, 365));
        let islamic = calendar("islamicCivil");
        let d = date_of(&islamic, 0, 1445, 12, 1);
        assert_eq!(range_of_unit(&islamic, d, UNIT_DAY, UNIT_MONTH), (1, 30));
        assert_eq!(range_of_unit(&islamic, d, UNIT_DAY, UNIT_YEAR), (1, 355));
        assert_eq!(range_of_unit(&islamic, d, UNIT_MONTH, UNIT_YEAR), (1, 12));
        assert_eq!(range_of_unit(&islamic, d, UNIT_ERA, UNIT_YEAR), (0, 1));
        assert_eq!(range_of_unit(&coptic, leap, UNIT_ERA, UNIT_YEAR), (0, 2));
    }

    #[test]
    fn fallbacks_are_typed_and_recorded() {
        assert_eq!(kind_for_identifier("gregorian"), CalendarKind::Gregorian);
        assert_eq!(fallback_note(CalendarKind::Gregorian), None);
        // .islamic and Umm al-Qura run civil arithmetic and
        // say so; both spellings resolve.
        for id in ["islamic", "islamicUmmAlQura", "islamic-umalqura"] {
            let kind = kind_for_identifier(id);
            assert!(matches!(kind, CalendarKind::IslamicCivilFallback(_)), "{id}");
            assert!(fallback_note(kind).is_some(), "{id}");
            assert_eq!(
                ymd(&calendar(id), greg_date(2024, 3, 11)),
                (0, 1445, 9, 1),
                "{id} civil fallback"
            );
        }
        assert_eq!(kind_for_identifier("islamic-civil"), CalendarKind::IslamicCivil);
        assert_eq!(kind_for_identifier("islamic-tbla"), CalendarKind::IslamicTabular);
        assert_eq!(kind_for_identifier("ethiopic-amete-alem"), CalendarKind::EthiopicAmeteAlem);
        // Unknown identifiers never claim to be Gregorian.
        let kind = kind_for_identifier("buddhist");
        assert_eq!(kind, CalendarKind::UnknownFallback);
        assert!(fallback_note(kind).is_some());
    }

    #[test]
    fn gregorian_path_unchanged() {
        let cal = calendar("gregorian");
        assert_eq!(ymd(&cal, greg_date(2024, 2, 29)), (1, 2024, 2, 29));
        assert_eq!(date_of(&cal, 1, 2024, 2, 29), greg_date(2024, 2, 29));
        assert_eq!(ymd(&cal, greg_date(0, 1, 1)), (0, 1, 1, 1));
        assert_eq!(date_of(&cal, 0, 1, 1, 1), greg_date(0, 1, 1));
        let d = date_of(&cal, 1, 2024, 1, 31);
        assert_eq!(ymd(&cal, date_by_adding_unit(&cal, d, UNIT_MONTH, 1)), (1, 2024, 2, 29));
        assert_eq!(range_of_unit(&cal, d, UNIT_DAY, UNIT_YEAR), (1, 366));
    }
}
