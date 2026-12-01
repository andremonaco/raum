//! Routines: plain-language instructions on a simple schedule
//! ("weekdays at 9: check that the staging deploy is green").
//!
//! A due routine becomes a report in the journal and is handled by the
//! next look, so it spends a look like any other report: the look budget
//! and the plan back-off apply. Firing is at-most-once per due time: a
//! routine missed while raum was closed fires once when it opens, not once
//! per missed slot.
//!
//! Everything here is pure; wall-clock time and the local UTC offset are
//! passed in.

use std::fmt;

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
const WEEKDAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

/// When a routine is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    EveryHours(u32),
    EveryDays(u32),
    /// Every day at a local time.
    Daily {
        hour: u8,
        minute: u8,
    },
    /// Monday to Friday at a local time.
    Weekdays {
        hour: u8,
        minute: u8,
    },
    /// One day a week (`0` = Monday) at a local time.
    Weekly {
        day: u8,
        hour: u8,
        minute: u8,
    },
}

impl Schedule {
    /// Read a schedule written the way people say it:
    /// `every 6 hours`, `every 2 days`, `hourly`, `daily`, `daily at 9`,
    /// `every day at 9:30`, `weekdays at 9`, `every weekday at 8am`,
    /// `mondays at 17`, `every friday at 4pm`, `weekly on monday at 9`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let lower = text.trim().to_ascii_lowercase();
        let words: Vec<&str> = lower
            .split_whitespace()
            .filter(|w| !matches!(*w, "every" | "on" | "at" | "weekly"))
            .collect();
        let bad = || {
            format!(
                "cannot read the schedule `{}` — try `every 6 hours`, `daily at 9`, \
                 `weekdays at 9:30` or `mondays at 17`",
                text.trim()
            )
        };
        match words.as_slice() {
            [] => Err(bad()),
            ["hourly" | "hour"] => Ok(Self::EveryHours(1)),
            ["daily" | "day"] => Ok(Self::EveryDays(1)),
            [n, unit] if n.parse::<u32>().is_ok() => {
                let n: u32 = n.parse().map_err(|_| bad())?;
                match *unit {
                    "hour" | "hours" | "h" if (1..=24 * 30).contains(&n) => Ok(Self::EveryHours(n)),
                    "day" | "days" | "d" if (1..=90).contains(&n) => Ok(Self::EveryDays(n)),
                    _ => Err(bad()),
                }
            }
            // `6h`, `2d`.
            [compact]
                if compact.is_ascii()
                    && compact.len() > 1
                    && compact[..compact.len() - 1].parse::<u32>().is_ok() =>
            {
                let (n, unit) = compact.split_at(compact.len() - 1);
                Self::parse(&format!("every {n} {unit}"))
            }
            [when, time] => {
                let (hour, minute) = parse_time(time).ok_or_else(bad)?;
                match *when {
                    "daily" | "day" => Ok(Self::Daily { hour, minute }),
                    "weekdays" | "weekday" => Ok(Self::Weekdays { hour, minute }),
                    day => weekday(day)
                        .map(|day| Self::Weekly { day, hour, minute })
                        .ok_or_else(bad),
                }
            }
            [when] if weekday(when).is_some() || matches!(*when, "weekdays" | "weekday") => Err(
                format!("say when on that day, for example `{} at 9`", text.trim()),
            ),
            _ => Err(bad()),
        }
    }

    /// The first time this schedule is due after `after_ms`.
    /// `offset_secs` is the local offset from UTC.
    pub fn next_after(self, after_ms: u64, offset_secs: i32) -> u64 {
        match self {
            Self::EveryHours(n) => after_ms + u64::from(n.max(1)) * HOUR_MS,
            Self::EveryDays(n) => after_ms + u64::from(n.max(1)) * DAY_MS,
            Self::Daily { hour, minute } => {
                next_slot(after_ms, offset_secs, hour, minute, |_| true)
            }
            Self::Weekdays { hour, minute } => {
                next_slot(after_ms, offset_secs, hour, minute, |day| day < 5)
            }
            Self::Weekly { day, hour, minute } => {
                next_slot(after_ms, offset_secs, hour, minute, |d| d == day)
            }
        }
    }
}

impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let plural = |n: u32, one: &str| {
            if n == 1 {
                format!("every {one}")
            } else {
                format!("every {n} {one}s")
            }
        };
        match *self {
            Self::EveryHours(n) => f.write_str(&plural(n, "hour")),
            Self::EveryDays(n) => f.write_str(&plural(n, "day")),
            Self::Daily { hour, minute } => write!(f, "daily at {hour:02}:{minute:02}"),
            Self::Weekdays { hour, minute } => write!(f, "weekdays at {hour:02}:{minute:02}"),
            Self::Weekly { day, hour, minute } => {
                let name = WEEKDAYS[usize::from(day % 7)];
                let mut chars = name.chars();
                let first = chars.next().map_or(' ', |c| c.to_ascii_uppercase());
                write!(f, "{first}{}s at {hour:02}:{minute:02}", chars.as_str())
            }
        }
    }
}

/// `9`, `09`, `9:30`, `09:30`, `9am`, `5pm`, `12am`.
fn parse_time(text: &str) -> Option<(u8, u8)> {
    let (text, pm) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(t), _) => (t, Some(false)),
        (_, Some(t)) => (t, Some(true)),
        _ => (text, None),
    };
    let (hour, minute) = match text.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?),
        Some(_) => return None,
        None => (text.parse::<u8>().ok()?, 0),
    };
    let hour = match pm {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(true) => hour % 12 + 12,
        Some(false) => hour % 12,
        None => hour,
    };
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// `0` = Monday. Accepts `mon`, `monday`, `mondays`.
fn weekday(word: &str) -> Option<u8> {
    let word = word.trim_end_matches('s');
    if word.len() < 3 {
        return None;
    }
    WEEKDAYS
        .iter()
        .position(|day| day.starts_with(word))
        .and_then(|i| u8::try_from(i).ok())
}

/// The first local `hour:minute` strictly after `after_ms` on a day `pick`
/// accepts (`0` = Monday).
fn next_slot(
    after_ms: u64,
    offset_secs: i32,
    hour: u8,
    minute: u8,
    pick: impl Fn(u8) -> bool,
) -> u64 {
    let offset_ms = i64::from(offset_secs) * 1000;
    let local = i64::try_from(after_ms).unwrap_or(i64::MAX) + offset_ms;
    let day_ms = i64::try_from(DAY_MS).unwrap_or(i64::MAX);
    let today = local.div_euclid(day_ms);
    let at = (i64::from(hour) * 60 + i64::from(minute)) * 60_000;
    for d in today..today + 8 {
        // 1970-01-01 was a Thursday (3 with Monday as 0).
        let weekday = u8::try_from((d + 3).rem_euclid(7)).unwrap_or(0);
        let slot = d * day_ms + at;
        if slot > local && pick(weekday) {
            return u64::try_from(slot - offset_ms).unwrap_or(u64::MAX);
        }
    }
    after_ms + DAY_MS
}

/// Whether a routine last fired (or first seen) at `last_ms` is due at
/// `now_ms`.
pub fn is_due(schedule: Schedule, last_ms: u64, now_ms: u64, offset_secs: i32) -> bool {
    now_ms >= schedule.next_after(last_ms, offset_secs)
}

/// Parse a `+0100` / `-0530` UTC offset, as `date +%z` prints it.
pub fn parse_utc_offset(text: &str) -> Option<i32> {
    let text = text.trim();
    let (sign, digits) = match text.split_at_checked(1)? {
        ("+", rest) => (1, rest),
        ("-", rest) => (-1, rest),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i32 = digits[..2].parse().ok()?;
    let minutes: i32 = digits[2..].parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-01 00:00 UTC, a Tuesday.
    const TUE: u64 = 1_796_083_200_000;

    #[test]
    fn schedules_read_the_way_people_write_them() {
        let ok = |s: &str| Schedule::parse(s).unwrap();
        assert_eq!(ok("every 6 hours"), Schedule::EveryHours(6));
        assert_eq!(ok("Every 6h"), Schedule::EveryHours(6));
        assert_eq!(ok("hourly"), Schedule::EveryHours(1));
        assert_eq!(ok("every 2 days"), Schedule::EveryDays(2));
        assert_eq!(ok("daily"), Schedule::EveryDays(1));
        assert_eq!(ok("daily at 9"), Schedule::Daily { hour: 9, minute: 0 });
        assert_eq!(
            ok("every day at 09:30"),
            Schedule::Daily {
                hour: 9,
                minute: 30
            }
        );
        assert_eq!(
            ok("weekdays at 8am"),
            Schedule::Weekdays { hour: 8, minute: 0 }
        );
        assert_eq!(
            ok("every weekday at 5pm"),
            Schedule::Weekdays {
                hour: 17,
                minute: 0
            }
        );
        assert_eq!(
            ok("mondays at 17"),
            Schedule::Weekly {
                day: 0,
                hour: 17,
                minute: 0
            }
        );
        assert_eq!(
            ok("weekly on fri at 12am"),
            Schedule::Weekly {
                day: 4,
                hour: 0,
                minute: 0
            }
        );
        for bad in [
            "",
            "sometimes",
            "every 0 hours",
            "every 1000 days",
            "daily at 25",
            "daily at 9:5",
            "13pm on mondays",
            "mondays",
            "every 3 weeks",
        ] {
            assert!(Schedule::parse(bad).is_err(), "{bad:?} should not parse");
        }
        assert!(Schedule::parse("mondays").unwrap_err().contains("say when"));
    }

    #[test]
    fn schedules_describe_themselves() {
        let says = |s: &str| Schedule::parse(s).unwrap().to_string();
        assert_eq!(says("every 6h"), "every 6 hours");
        assert_eq!(says("daily"), "every day");
        assert_eq!(says("weekdays at 9:30"), "weekdays at 09:30");
        assert_eq!(says("every friday at 4pm"), "Fridays at 16:00");
    }

    #[test]
    fn local_slots_follow_the_offset_and_the_weekday() {
        let utc = 0;
        let cet = 3600;
        // Tuesday 00:00 UTC → daily at 9 is Tuesday 09:00 UTC, or 08:00 UTC in CET.
        let daily = Schedule::Daily { hour: 9, minute: 0 };
        assert_eq!(daily.next_after(TUE, utc), TUE + 9 * HOUR_MS);
        assert_eq!(daily.next_after(TUE, cet), TUE + 8 * HOUR_MS);
        // Strictly after: at 09:00 sharp the next one is tomorrow.
        assert_eq!(
            daily.next_after(TUE + 9 * HOUR_MS, utc),
            TUE + DAY_MS + 9 * HOUR_MS
        );
        // Weekdays from Friday evening → Monday.
        let friday_evening = TUE + 3 * DAY_MS + 20 * HOUR_MS;
        let weekdays = Schedule::Weekdays { hour: 9, minute: 0 };
        assert_eq!(
            weekdays.next_after(friday_evening, utc),
            TUE + 6 * DAY_MS + 9 * HOUR_MS
        );
        // Mondays from Tuesday → next Monday.
        let monday = Schedule::Weekly {
            day: 0,
            hour: 17,
            minute: 0,
        };
        assert_eq!(monday.next_after(TUE, utc), TUE + 6 * DAY_MS + 17 * HOUR_MS);
        // West of UTC it is still Monday evening: Monday 23:00 local is
        // Tuesday 04:00 UTC, the same night.
        let late = Schedule::Weekly {
            day: 0,
            hour: 23,
            minute: 0,
        };
        assert_eq!(late.next_after(TUE, -5 * 3600), TUE + 4 * HOUR_MS);
        assert_eq!(
            Schedule::EveryHours(6).next_after(TUE, cet),
            TUE + 6 * HOUR_MS
        );
    }

    #[test]
    fn a_routine_is_due_once_its_next_slot_has_passed() {
        let daily = Schedule::Daily { hour: 9, minute: 0 };
        // First seen at 08:00, due from 09:00.
        let seen = TUE + 8 * HOUR_MS;
        assert!(!is_due(daily, seen, TUE + 8 * HOUR_MS + 59 * 60_000, 0));
        assert!(is_due(daily, seen, TUE + 9 * HOUR_MS, 0));
        // Fired at 15:00 after being missed: next at tomorrow 09:00, once.
        let fired = TUE + 15 * HOUR_MS;
        assert!(!is_due(daily, fired, TUE + 23 * HOUR_MS, 0));
        assert!(is_due(daily, fired, TUE + DAY_MS + 9 * HOUR_MS, 0));
    }

    #[test]
    fn utc_offsets_parse_as_date_prints_them() {
        assert_eq!(parse_utc_offset("+0100\n"), Some(3600));
        assert_eq!(parse_utc_offset("-0530"), Some(-(5 * 3600 + 30 * 60)));
        assert_eq!(parse_utc_offset("+0000"), Some(0));
        assert_eq!(parse_utc_offset("CET"), None);
        assert_eq!(parse_utc_offset("+01"), None);
        assert_eq!(parse_utc_offset(""), None);
    }
}
