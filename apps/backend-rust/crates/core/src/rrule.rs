//! RFC 5545 recurrence expansion for task occurrences.
//!
//! This replaces the `rrule` crate, which is chrono-only and therefore kept the
//! unmaintained `chrono` / `chrono-tz` crates in the dependency graph. The task
//! model only needs civil dates, so this module expands a rule to a stream of
//! [`Date`] values with `jiff` doing the calendar arithmetic.
//!
//! Supported: `FREQ` (`DAILY`/`WEEKLY`/`MONTHLY`/`YEARLY`, plus the higher
//! frequencies treated as daily because occurrences are day-granular),
//! `INTERVAL`, `COUNT`, `UNTIL`, `BYMONTH`, `BYMONTHDAY` (including negatives),
//! `BYDAY` (including `nMO` ordinals for monthly/yearly rules), `BYSETPOS` and
//! `WKST`. Anything that cannot be parsed yields no occurrences, which is the
//! same "nothing to do" behaviour a malformed rule had before.

use jiff::civil::{Date, Weekday as JiffWeekday};
use jiff::Span;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone)]
struct ByDay {
    ordinal: Option<i32>,
    weekday: JiffWeekday,
}

#[derive(Debug, Clone)]
struct Rule {
    freq: Freq,
    interval: i64,
    count: Option<usize>,
    until: Option<Date>,
    by_month: Vec<i8>,
    by_month_day: Vec<i32>,
    by_day: Vec<ByDay>,
    by_set_pos: Vec<i32>,
    week_start: JiffWeekday,
    start_day: i32,
}

impl Rule {
    fn parse(raw: &str) -> Option<Self> {
        let text = raw
            .trim()
            .strip_prefix("RRULE:")
            .or_else(|| raw.trim().strip_prefix("rrule:"))
            .unwrap_or(raw)
            .trim();
        let mut freq = None;
        let mut interval = 1i64;
        let mut count = None;
        let mut until = None;
        let mut by_month = Vec::new();
        let mut by_month_day = Vec::new();
        let mut by_day = Vec::new();
        let mut by_set_pos = Vec::new();
        let mut week_start = JiffWeekday::Monday;

        for part in text.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (key, value) = part.split_once('=')?;
            match key.trim().to_ascii_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match value.trim().to_ascii_uppercase().as_str() {
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        "YEARLY" => Freq::Yearly,
                        // Occurrences are dates, so sub-daily rules collapse to
                        // one occurrence per matching day.
                        "HOURLY" | "MINUTELY" | "SECONDLY" => Freq::Daily,
                        _ => return None,
                    })
                }
                "INTERVAL" => {
                    let parsed = value.trim().parse::<i64>().ok()?;
                    if parsed < 1 {
                        return None;
                    }
                    interval = parsed;
                }
                "COUNT" => count = Some(value.trim().parse::<usize>().ok()?),
                "UNTIL" => until = parse_until(value.trim()),
                "BYMONTH" => {
                    by_month = value
                        .split(',')
                        .map(|v| v.trim().parse::<i8>().ok())
                        .collect::<Option<Vec<_>>>()?;
                    if by_month.iter().any(|m| !(1..=12).contains(m)) {
                        return None;
                    }
                }
                "BYMONTHDAY" => {
                    by_month_day = value
                        .split(',')
                        .map(|v| v.trim().parse::<i32>().ok())
                        .collect::<Option<Vec<_>>>()?;
                    if by_month_day.iter().any(|d| *d == 0 || *d < -31 || *d > 31) {
                        return None;
                    }
                }
                "BYDAY" => {
                    by_day = value
                        .split(',')
                        .map(parse_by_day)
                        .collect::<Option<Vec<_>>>()?;
                }
                "BYSETPOS" => {
                    by_set_pos = value
                        .split(',')
                        .map(|v| v.trim().parse::<i32>().ok())
                        .collect::<Option<Vec<_>>>()?;
                }
                "WKST" => week_start = parse_weekday(value.trim())?,
                // Unknown keys are ignored rather than rejecting the rule, so a
                // calendar import with an exotic clause still yields the dates
                // this app understands.
                _ => {}
            }
        }

        Some(Self {
            freq: freq?,
            interval,
            count,
            until,
            by_month,
            by_month_day,
            by_day,
            by_set_pos,
            week_start,
            start_day: 0,
        })
    }
}

fn parse_until(value: &str) -> Option<Date> {
    let date_part = value.split(['T', 't']).next().unwrap_or(value).trim();
    let date_part = date_part.get(..10.min(date_part.len()))?;
    if date_part.contains('-') {
        date_part.parse::<Date>().ok()
    } else {
        // Basic format YYYYMMDD.
        let basic = value.trim().get(..8)?;
        Date::strptime("%Y%m%d", basic).ok()
    }
}

fn parse_weekday(value: &str) -> Option<JiffWeekday> {
    Some(match value.to_ascii_uppercase().as_str() {
        "MO" => JiffWeekday::Monday,
        "TU" => JiffWeekday::Tuesday,
        "WE" => JiffWeekday::Wednesday,
        "TH" => JiffWeekday::Thursday,
        "FR" => JiffWeekday::Friday,
        "SA" => JiffWeekday::Saturday,
        "SU" => JiffWeekday::Sunday,
        _ => return None,
    })
}

fn parse_by_day(value: &str) -> Option<ByDay> {
    let value = value.trim();
    if value.len() < 2 {
        return None;
    }
    let (prefix, day) = value.split_at(value.len() - 2);
    let weekday = parse_weekday(day)?;
    let ordinal = if prefix.is_empty() {
        None
    } else {
        Some(prefix.parse::<i32>().ok()?)
    };
    Some(ByDay { ordinal, weekday })
}

fn start_of_week(date: Date, week_start: JiffWeekday) -> Date {
    let offset =
        (date.weekday().to_monday_zero_offset() - week_start.to_monday_zero_offset()).rem_euclid(7);
    date.checked_sub(Span::new().days(i64::from(offset)))
        .expect("date underflow while aligning to week start")
}

fn nth_weekday_in_month(year: i16, month: i8, weekday: JiffWeekday, ordinal: i32) -> Option<Date> {
    let first = Date::new(year, month, 1).ok()?;
    let days_in_month = i64::from(first.days_in_month());
    let day = if ordinal > 0 {
        let offset = (weekday.to_monday_zero_offset() - first.weekday().to_monday_zero_offset())
            .rem_euclid(7) as i64;
        1 + offset + (i64::from(ordinal) - 1) * 7
    } else {
        let last = Date::new(year, month, i8::try_from(days_in_month).ok()?).ok()?;
        let offset = (last.weekday().to_monday_zero_offset() - weekday.to_monday_zero_offset())
            .rem_euclid(7) as i64;
        days_in_month - offset - (i64::from(ordinal.abs()) - 1) * 7
    };
    if day < 1 || day > days_in_month {
        return None;
    }
    Date::new(year, month, i8::try_from(day).ok()?).ok()
}

fn month_day(date: Date, day: i32) -> Option<Date> {
    let days_in_month = i64::from(date.days_in_month());
    let resolved = if day > 0 {
        i64::from(day)
    } else {
        days_in_month + i64::from(day) + 1
    };
    if resolved < 1 || resolved > days_in_month {
        return None;
    }
    Date::new(date.year(), date.month(), i8::try_from(resolved).ok()?).ok()
}

impl Rule {
    /// Candidate dates for the Nth period, sorted ascending.
    fn candidates(&self, start: Date, period: i64) -> Vec<Date> {
        let mut out = Vec::new();
        match self.freq {
            Freq::Daily => {
                if let Ok(date) = start.checked_add(Span::new().days(period * self.interval)) {
                    if self.daily_limitations_allow(date) {
                        out.push(date);
                    }
                }
            }
            Freq::Weekly => {
                let week_start = start_of_week(start, self.week_start);
                let base = week_start
                    .checked_add(Span::new().weeks(period * self.interval))
                    .ok();
                if let Some(base) = base {
                    let mut weekdays: Vec<JiffWeekday> = if self.by_day.is_empty() {
                        vec![start.weekday()]
                    } else {
                        self.by_day.iter().map(|d| d.weekday).collect()
                    };
                    weekdays.sort_by_key(|w| w.to_monday_zero_offset());
                    weekdays.dedup();
                    for weekday in weekdays {
                        let offset = (weekday.to_monday_zero_offset()
                            - base.weekday().to_monday_zero_offset())
                        .rem_euclid(7);
                        if let Ok(date) = base.checked_add(Span::new().days(i64::from(offset))) {
                            out.push(date);
                        }
                    }
                }
            }
            Freq::Monthly => {
                if let Ok(month_start) = start
                    .first_of_month()
                    .checked_add(Span::new().months(period * self.interval))
                {
                    out.extend(self.days_in_month(month_start));
                }
            }
            Freq::Yearly => {
                if let Ok(year_start) = start
                    .first_of_year()
                    .checked_add(Span::new().years(period * self.interval))
                {
                    let months: Vec<i8> = if self.by_month.is_empty() {
                        vec![start.month()]
                    } else {
                        self.by_month.clone()
                    };
                    for month in months {
                        if let Ok(month_start) = Date::new(year_start.year(), month, 1) {
                            out.extend(self.days_in_month(month_start));
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// DAILY rules treat BYMONTH/BYMONTHDAY/BYDAY as limits, not expansions.
    fn daily_limitations_allow(&self, date: Date) -> bool {
        if !self.by_month.is_empty() && !self.by_month.contains(&date.month()) {
            return false;
        }
        if !self.by_month_day.is_empty() {
            let day = i32::from(date.day());
            let negative = day - i32::from(date.days_in_month()) - 1;
            if !self.by_month_day.contains(&day) && !self.by_month_day.contains(&negative) {
                return false;
            }
        }
        if !self.by_day.is_empty()
            && !self
                .by_day
                .iter()
                .any(|entry| entry.ordinal.is_none() && entry.weekday == date.weekday())
        {
            return false;
        }
        true
    }

    fn days_in_month(&self, month_start: Date) -> Vec<Date> {
        let mut out = Vec::new();
        let limited_by_month =
            self.by_month.is_empty() || self.by_month.contains(&month_start.month());
        if !limited_by_month {
            return out;
        }

        let has_month_day = !self.by_month_day.is_empty();
        let has_by_day = !self.by_day.is_empty();

        if has_month_day {
            for day in &self.by_month_day {
                if let Some(date) = month_day(month_start, *day) {
                    out.push(date);
                }
            }
        }
        if has_by_day {
            for entry in &self.by_day {
                match entry.ordinal {
                    Some(ordinal) => {
                        if let Some(date) = nth_weekday_in_month(
                            month_start.year(),
                            month_start.month(),
                            entry.weekday,
                            ordinal,
                        ) {
                            out.push(date);
                        }
                    }
                    None => {
                        let mut date = month_start;
                        let days = i64::from(month_start.days_in_month());
                        for _ in 0..days {
                            if date.weekday() == entry.weekday {
                                out.push(date);
                            }
                            match date.checked_add(Span::new().days(1)) {
                                Ok(next) => date = next,
                                Err(_) => break,
                            }
                        }
                    }
                }
            }
        }
        if !has_month_day && !has_by_day {
            // Default: the rule's day-of-month within the period's month.
            if let Some(date) = month_day(month_start, self.default_day()) {
                out.push(date);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn default_day(&self) -> i32 {
        // `days_in_month` is always called with the start date's month for
        // MONTHLY and the start month for YEARLY, so the start day is the
        // correct default. It is stored on the rule when parsed.
        self.start_day
    }
}

/// Expand a rule to occurrence dates starting at `start`.
///
/// `max_occurrences` bounds the result, `until` is an inclusive ceiling from
/// the task row, and `horizon` is an inclusive UI/background ceiling. Results
/// never precede `start`.
pub fn expand(start: Date, rule: &str, max_occurrences: usize) -> Vec<Date> {
    if max_occurrences == 0 {
        return Vec::new();
    }
    let Some(mut parsed) = Rule::parse(rule) else {
        return Vec::new();
    };
    parsed.start_day = start.day() as i32;
    let hard_stop = start.checked_add(Span::new().years(200)).unwrap_or(start);
    let mut out = Vec::with_capacity(max_occurrences.min(256));
    let mut period = 0i64;
    while out.len() < max_occurrences && period < 100_000 {
        let candidates = parsed.candidates(start, period);
        // A period is past the scan window once its earliest candidate is.
        if let Some(first) = candidates.first() {
            if *first > hard_stop {
                break;
            }
        } else if period > 400 {
            // A yearly rule with fewer than one occurrence per period still
            // advances the year; stop once the window is exhausted.
            let too_far = parsed.freq.eq(&Freq::Yearly)
                && start
                    .year()
                    .checked_add(i16::try_from(period * parsed.interval).unwrap_or(0))
                    .map(|year| year > start.year().saturating_add(200))
                    .unwrap_or(true);
            if too_far {
                break;
            }
        }
        period += 1;
        if candidates.is_empty() {
            continue;
        }
        let selected = if parsed.by_set_pos.is_empty() {
            candidates
        } else {
            let mut picked = Vec::new();
            for position in &parsed.by_set_pos {
                let index = if *position > 0 {
                    usize::try_from(*position - 1).ok()
                } else {
                    candidates
                        .len()
                        .checked_sub(usize::try_from(-position).unwrap_or(usize::MAX))
                };
                if let Some(index) = index {
                    if let Some(date) = candidates.get(index) {
                        picked.push(*date);
                    }
                }
            }
            picked.sort_unstable();
            picked.dedup();
            picked
        };
        for date in selected {
            if date < start {
                continue;
            }
            if let Some(until) = parsed.until {
                if date > until {
                    return out;
                }
            }
            if out.last() != Some(&date) {
                out.push(date);
            }
            if out.len() >= max_occurrences {
                return out;
            }
            if let Some(count) = parsed.count {
                if out.len() >= count {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i16, m: i8, d: i8) -> Date {
        Date::new(y, m, d).unwrap()
    }

    #[test]
    fn daily() {
        let dates = expand(date(2026, 1, 1), "FREQ=DAILY", 5);
        assert_eq!(
            dates,
            vec![
                date(2026, 1, 1),
                date(2026, 1, 2),
                date(2026, 1, 3),
                date(2026, 1, 4),
                date(2026, 1, 5),
            ]
        );
    }

    #[test]
    fn weekly_interval() {
        let dates = expand(date(2026, 1, 1), "FREQ=WEEKLY;INTERVAL=2;COUNT=3", 10);
        assert_eq!(
            dates,
            vec![date(2026, 1, 1), date(2026, 1, 15), date(2026, 1, 29)]
        );
    }

    #[test]
    fn weekly_by_day() {
        let dates = expand(date(2026, 1, 1), "FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=4", 10);
        assert_eq!(
            dates,
            vec![
                date(2026, 1, 2),
                date(2026, 1, 5),
                date(2026, 1, 7),
                date(2026, 1, 9),
            ]
        );
    }

    #[test]
    fn monthly_skips_short_months() {
        let dates = expand(date(2026, 1, 31), "FREQ=MONTHLY;BYMONTHDAY=31", 4);
        assert_eq!(
            dates,
            vec![
                date(2026, 1, 31),
                date(2026, 3, 31),
                date(2026, 5, 31),
                date(2026, 7, 31),
            ]
        );
    }

    #[test]
    fn monthly_ordinal_weekday() {
        let dates = expand(date(2026, 1, 1), "FREQ=MONTHLY;BYDAY=2TU;COUNT=3", 10);
        assert_eq!(
            dates,
            vec![date(2026, 1, 13), date(2026, 2, 10), date(2026, 3, 10)]
        );
    }

    #[test]
    fn count_and_until() {
        let dates = expand(date(2026, 1, 1), "FREQ=DAILY;COUNT=3", 10);
        assert_eq!(dates.len(), 3);
        let dates = expand(date(2026, 1, 1), "FREQ=DAILY;UNTIL=20260103", 10);
        assert_eq!(dates.len(), 3);
    }

    #[test]
    fn yearly() {
        let dates = expand(date(2026, 6, 20), "FREQ=YEARLY;BYMONTHDAY=20;COUNT=3", 10);
        assert_eq!(
            dates,
            vec![date(2026, 6, 20), date(2027, 6, 20), date(2028, 6, 20)]
        );
    }

    #[test]
    fn ui_generated_rules() {
        // The AI's weekday rule.
        let dates = expand(
            date(2026, 1, 5),
            "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;COUNT=5",
            10,
        );
        assert_eq!(
            dates,
            vec![
                date(2026, 1, 5),
                date(2026, 1, 6),
                date(2026, 1, 7),
                date(2026, 1, 8),
                date(2026, 1, 9),
            ]
        );
        // The date picker's monthly and yearly rules.
        let dates = expand(date(2026, 1, 20), "FREQ=MONTHLY;BYMONTHDAY=20;COUNT=3", 10);
        assert_eq!(
            dates,
            vec![date(2026, 1, 20), date(2026, 2, 20), date(2026, 3, 20)]
        );
        let dates = expand(date(2026, 6, 20), "FREQ=YEARLY;BYMONTHDAY=20;COUNT=2", 10);
        assert_eq!(dates, vec![date(2026, 6, 20), date(2027, 6, 20)]);
    }

    #[test]
    fn until_datetime_prefix_and_last_day() {
        let dates = expand(
            date(2026, 1, 1),
            "RRULE:FREQ=DAILY;UNTIL=20260103T000000Z",
            10,
        );
        assert_eq!(dates.len(), 3);
        let dates = expand(
            date(2026, 1, 1),
            "rrule:freq=monthly;bymonthday=-1;count=3",
            10,
        );
        assert_eq!(
            dates,
            vec![date(2026, 1, 31), date(2026, 2, 28), date(2026, 3, 31)]
        );
    }

    #[test]
    fn malformed_yields_nothing() {
        assert!(expand(date(2026, 1, 1), "NOT A RULE", 10).is_empty());
        assert!(expand(date(2026, 1, 1), "FREQ=FORTNIGHTLY", 10).is_empty());
    }
}
