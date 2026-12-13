//! The game's event calendar, as the collector reads it from the login
//! messages: holidays, hot zone seasons, raid tiers and progression-server
//! unlocks, each with a start and an end in US Pacific time.
//!
//! The game gives dates loosely, and they are resolved here against a year:
//!
//! - no `year` means every year; a `year` means that year only;
//! - an end month before the start month crosses the new year;
//! - `weekday` with `day_to` is a floating date, the day from `day` to
//!   `day_to` (which may run into the next month) that falls on `weekday`,
//!   Sunday 0. The numbering is not documented; Sunday 0 makes nearly every
//!   floating entry run Wednesday (patch day) to Tuesday night, and Feast of
//!   Giving end on the Sunday after Thanksgiving in 2024, 2025 and 2026;
//! - an `hour` past 23 runs into the next day.

use serde::{Deserialize, Serialize};
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

/// The progression servers' unlocks: most of the dated entries.
pub const UNLOCK_CATEGORY: i64 = 4492;

/// One end of an entry, as the game gives it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct When {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    pub month: u8,
    pub day: u8,
    #[serde(default)]
    pub hour: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_to: Option<u8>,
}

/// One schedule entry with its event's category.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CalendarEntry {
    pub id: i64,
    #[serde(default)]
    pub event: i64,
    pub name: String,
    #[serde(default)]
    pub category: i64,
    #[serde(default)]
    pub kind: i64,
    #[serde(default)]
    pub tz: String,
    pub start: When,
    pub end: When,
}

/// `collected-calendar.json`, from tools/import-collected.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CalendarFile {
    #[serde(default)]
    pub entries: Vec<CalendarEntry>,
}

/// One run of an entry, in Pacific local time.
#[derive(Debug, Clone)]
pub struct Occurrence<'a> {
    pub entry: &'a CalendarEntry,
    pub start: PrimitiveDateTime,
    pub end: PrimitiveDateTime,
}

impl CalendarEntry {
    pub fn yearly(&self) -> bool {
        self.start.year.is_none()
    }

    pub fn unlock(&self) -> bool {
        self.category == UNLOCK_CATEGORY
    }

    /// The name to show: the game's own, with internal CamelCase names
    /// ("NewHotZonesWinter") spaced out.
    pub fn title(&self) -> String {
        let n = self.name.trim();
        if let Some(season) = n.strip_prefix("NewHotZones") {
            return format!("Hot zones: {season}");
        }
        if n.contains(' ') || !n.chars().any(|c| c.is_ascii_lowercase()) {
            return n.to_string();
        }
        let mut out = String::new();
        let mut prev_lower = false;
        for c in n.chars() {
            if c.is_ascii_uppercase() && prev_lower {
                out.push(' ');
            }
            prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
            out.push(c);
        }
        out
    }

    /// This entry's run that starts in `year` (its own year for a one-off).
    pub fn in_year(&self, year: i32) -> Option<Occurrence<'_>> {
        let sy = self.start.year.unwrap_or(year);
        let start = resolve(&self.start, sy)?;
        let ey = self.end.year.unwrap_or(if self.end.month < self.start.month { sy + 1 } else { sy });
        let mut end = resolve(&self.end, ey)?;
        if end < start && self.end.year.is_none() {
            end = resolve(&self.end, ey + 1)?;
        }
        (end >= start).then_some(Occurrence { entry: self, start, end })
    }

    /// Every run that overlaps `from..to` (Pacific).
    pub fn between(&self, from: PrimitiveDateTime, to: PrimitiveDateTime) -> Vec<Occurrence<'_>> {
        let years: Vec<i32> = match self.start.year {
            Some(y) => vec![y],
            None => (from.year() - 1..=to.year()).collect(),
        };
        years
            .into_iter()
            .filter_map(|y| self.in_year(y))
            .filter(|o| o.start < to && o.end >= from)
            .collect()
    }
}

fn resolve(w: &When, year: i32) -> Option<PrimitiveDateTime> {
    let month = Month::try_from(w.month).ok()?;
    let mut d = Date::from_calendar_date(year, month, w.day).ok()?;
    if let Some(wd) = w.weekday {
        // Seven days from `day` hold each weekday once; day_to only says
        // where that window ends, which is day + 6.
        let mut found = None;
        for i in 0..7 {
            let x = d + Duration::days(i);
            if x.weekday().number_days_from_sunday() == wd {
                found = Some(x);
                break;
            }
        }
        d = found?;
    }
    Some(PrimitiveDateTime::new(d, Time::MIDNIGHT) + Duration::hours(w.hour as i64))
}

/// US Pacific's offset at a Pacific local time: daylight time from the second
/// Sunday of March to the first Sunday of November, both at 2 AM.
pub fn pacific_offset(local: PrimitiveDateTime) -> UtcOffset {
    let y = local.year();
    let nth_sunday = |m: Month, n: i64| -> PrimitiveDateTime {
        let first = Date::from_calendar_date(y, m, 1).expect("valid");
        let to_sun = (7 - first.weekday().number_days_from_sunday() as i64) % 7;
        PrimitiveDateTime::new(first + Duration::days(to_sun + 7 * (n - 1)), Time::MIDNIGHT)
            + Duration::hours(2)
    };
    let dst = local >= nth_sunday(Month::March, 2) && local < nth_sunday(Month::November, 1);
    UtcOffset::from_hms(if dst { -7 } else { -8 }, 0, 0).expect("valid")
}

/// Now, as a Pacific local time.
pub fn pacific_now() -> PrimitiveDateTime {
    to_pacific(OffsetDateTime::now_utc())
}

pub fn to_pacific(t: OffsetDateTime) -> PrimitiveDateTime {
    let utc = PrimitiveDateTime::new(t.to_offset(UtcOffset::UTC).date(), t.to_offset(UtcOffset::UTC).time());
    // The offset depends on the local time; guess standard, then check.
    let guess = utc + Duration::hours(-8);
    let off = pacific_offset(guess);
    utc + Duration::seconds(off.whole_seconds() as i64)
}

/// A Pacific local time as UTC, for a `<time datetime>` the browser can show
/// in the reader's own zone.
pub fn pacific_to_utc(local: PrimitiveDateTime) -> OffsetDateTime {
    local.assume_offset(pacific_offset(local)).to_offset(UtcOffset::UTC)
}

/// Every run overlapping `from..to`, sorted by start then name.
pub fn occurrences(entries: &[CalendarEntry], from: PrimitiveDateTime, to: PrimitiveDateTime)
    -> Vec<Occurrence<'_>> {
    let mut v: Vec<Occurrence> = entries.iter().flat_map(|e| e.between(from, to)).collect();
    v.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.entry.name.cmp(&b.entry.name)));
    v
}

/// What is on at `now`.
pub fn running(entries: &[CalendarEntry], now: PrimitiveDateTime) -> Vec<Occurrence<'_>> {
    occurrences(entries, now, now + Duration::seconds(1))
        .into_iter()
        .filter(|o| o.start <= now && now <= o.end)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn w(month: u8, day: u8, hour: u8) -> When {
        When { month, day, hour, ..Default::default() }
    }
    fn entry(start: When, end: When) -> CalendarEntry {
        CalendarEntry { id: 1, name: "x".into(), start, end, ..Default::default() }
    }

    #[test]
    fn crosses_new_year() {
        let e = entry(w(12, 3, 0), w(1, 7, 23));
        let o = e.in_year(2026).unwrap();
        assert_eq!(o.start, datetime!(2026-12-03 0:00));
        assert_eq!(o.end, datetime!(2027-01-07 23:00));
        assert_eq!(running(std::slice::from_ref(&e), datetime!(2027-01-02 12:00)).len(), 1);
        assert_eq!(running(std::slice::from_ref(&e), datetime!(2027-01-08 12:00)).len(), 0);
    }

    #[test]
    fn floating_feast_of_giving() {
        let e = entry(
            When { weekday: Some(3), day_to: Some(12), ..w(11, 6, 0) },
            When { weekday: Some(0), day_to: Some(2), ..w(11, 26, 23) },
        );
        let o = e.in_year(2026).unwrap();
        assert_eq!(o.start, datetime!(2026-11-11 0:00)); // a Wednesday
        assert_eq!(o.end, datetime!(2026-11-29 23:00)); // Sunday after Thanksgiving
        let o = e.in_year(2024).unwrap();
        assert_eq!(o.end, datetime!(2024-12-01 23:00)); // window runs into December
    }

    #[test]
    fn late_hour_and_one_off() {
        let e = entry(When { year: Some(2019), ..w(3, 1, 26) }, When { year: Some(2019), ..w(3, 1, 28) });
        let o = e.in_year(2026).unwrap();
        assert_eq!(o.start, datetime!(2019-03-02 2:00));
        assert!(e.between(datetime!(2026-01-01 0:00), datetime!(2027-01-01 0:00)).is_empty());
    }

    #[test]
    fn pacific() {
        assert_eq!(pacific_offset(datetime!(2026-12-07 12:00)).whole_hours(), -8);
        assert_eq!(pacific_offset(datetime!(2026-07-01 12:00)).whole_hours(), -7);
        assert_eq!(pacific_to_utc(datetime!(2026-12-03 0:00)).hour(), 8);
        assert_eq!(to_pacific(datetime!(2026-12-08 04:00 UTC)), datetime!(2026-12-07 20:00));
    }

    #[test]
    fn titles() {
        let mut e = entry(w(1, 1, 0), w(1, 2, 0));
        e.name = "NewHotZonesWinter".into();
        assert_eq!(e.title(), "Hot zones: Winter");
        e.name = "FreeNag00".into();
        assert_eq!(e.title(), "Free Nag00");
        e.name = "Feast of Giving".into();
        assert_eq!(e.title(), "Feast of Giving");
    }
}
