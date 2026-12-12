# Swift Foundation fixed-month calendars (oracle)

Source: swiftlang/swift-foundation, Apache-2.0 with Runtime
Library Exception. Commit 4eb31f9 (#2485, 2026-12-12) adds the
Islamic calendar with months from the moon;
Docs/Fixed_Month_Calendars.md pins the arithmetic of the whole
fixed-month family. Semantics only; our code is our own.

## The rules

A fixed-month calendar has a fixed number of months per year;
each month has a known length and at most one changes length in
a leap year. Dates come from a formula (Umm al-Qura also uses a
table; `.islamic` uses the moon).

- Coptic and Ethiopic (3 calendars): 13 months; months 1-12 are
  30 days, month 13 is 5, or 6 in a leap year (every 4th year).
  Coptic year 1 starts 29 Aug 284 Julian; Amete Mihret year 1
  starts 29 Aug 8 Julian; Amete Alem year 1 is 5500 years before
  Amete Mihret year 1. Coptic/Amete Mihret era 1 counts forward,
  era 0 backward; Amete Alem has one era.
- Persian: months 1-6 are 31, 7-11 are 30, 12 is 29 or 30 in a
  leap year; 8 leap years per 33, with a correction table of 78
  years (1502-2987) moving some year starts by one day (first
  change: 1503 starts 20 Mar 2124). Year 1 starts Gregorian
  21 Mar 622.
- Indian: month 1 is 30, or 31 in a leap year; months 2-6 are
  31, 7-12 are 30; leap when the Gregorian year 78 years later
  is a leap year. Year 1 starts Gregorian 22 Mar 79.
- Islamic civil and tabular: 12 months; odd months 30, even 29,
  month 12 is 30 in a leap year; 11 leap years per 30-year
  cycle (years 2, 5, 7, 10, 13, 16, 18, 21, 24, 26, 29). Year 1
  starts Gregorian 19 Jul 622 (civil) or 18 Jul 622 (tabular,
  one day earlier throughout).
- Islamic Umm al-Qura: month lengths and year starts from the
  KACST table for 1300-1600 AH (months 29 or 30, no fixed
  pattern); civil rules outside that range.
- `.islamic` (astronomical): a month starts on the first day
  whose 00:00 UTC comes after the new moon; the new moon comes
  from a simple sun/moon model (Duffett-Smith) with a sun
  correction table for 1899-2100. Months are 29 or 30 days;
  year 1 starts Gregorian 18 Jul 622; the date comes from the
  local day.
- Eras/quarters: Persian, Indian, Amete Alem and the Islamic
  calendars have one era; years below 1 keep that era (except
  Amete Alem). The 13th Coptic/Ethiopic month falls in quarter
  4. Era 1 (and the single eras) start on day 1 of year 1; years
  before year 1 in Persian/Indian/Islamic belong to no era
  interval.

## Audit of ours (2026-12-12)

CalendarState (crates/foundation wave1.rs) stores the calendar
identifier, but components_from_date and date_from_components
always convert through Gregorian civil_from_days /
days_from_civil. A guest creating an islamic, coptic, persian,
indian or ethiopic calendar receives Gregorian year/month/day
under that calendar's name; era handling is Gregorian (era 0
before year 1).

## Adoption

verify/fixed-month-calendars: identifier-aware conversion for
the arithmetic family (islamic-civil, islamic-tbla, coptic,
ethiopic/amete-alem, persian, indian) in both directions, with
the era and quarter rules above; unknown identifiers keep the
Gregorian path only for "gregorian" and refuse nothing silently
elsewhere (typed fallback recorded). `.islamic` moon months and
the Umm al-Qura KACST table are named follow-ons, not faked:
until they land, those identifiers use civil arithmetic and say
so in the probe expectations. Probe: round-trip anchors per
calendar (epoch dates above; a modern anchor per calendar, e.g.
Gregorian 2024-03-11 = 1 Ramadan 1445 civil), leap-cycle
boundaries, era edges, dateByAdding month/year across a leap
month.
