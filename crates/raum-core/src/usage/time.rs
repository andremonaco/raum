//! Tiny, dependency-free time helpers for the usage readers.
//!
//! Harness transcripts stamp every record with an RFC 3339 string
//! (`2026-12-01T09:52:00.661Z`). raum-core has no date crate, and pulling one
//! in for a single parse is not worth the build weight, so this module carries
//! the two conversions the usage code needs: RFC 3339 → unix milliseconds, and
//! unix milliseconds → a local calendar day (given the UTC offset the frontend
//! reports — the backend never consults the system timezone database).

pub const MS_PER_MINUTE: i64 = 60_000;
pub const MS_PER_HOUR: i64 = 60 * MS_PER_MINUTE;
pub const MS_PER_DAY: i64 = 24 * MS_PER_HOUR;

/// Days since 1970-01-01 for a proleptic Gregorian civil date
/// (Howard Hinnant's `days_from_civil`, public-domain algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: `(year, month, day)` for a day number.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn digits(bytes: &[u8], at: usize, len: usize) -> Option<i64> {
    let slice = bytes.get(at..at + len)?;
    let mut value = 0i64;
    for &b in slice {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(b - b'0');
    }
    Some(value)
}

/// Parse an RFC 3339 timestamp into unix milliseconds.
///
/// Accepts `T`/`t`/space as the date-time separator, an optional fraction of
/// any length (truncated to milliseconds) and either `Z` or a `±HH:MM` /
/// `±HHMM` offset. Returns `None` for anything else rather than guessing.
#[must_use]
pub fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let b = raw.trim().as_bytes();
    let year = digits(b, 0, 4)?;
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let month = digits(b, 5, 2)?;
    let day = digits(b, 8, 2)?;
    if !matches!(b.get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    let hour = digits(b, 11, 2)?;
    if b.get(13) != Some(&b':') || b.get(16) != Some(&b':') {
        return None;
    }
    let minute = digits(b, 14, 2)?;
    let second = digits(b, 17, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    // Leap seconds (`:60`) clamp onto :59 instead of failing the record.
    let second = second.min(59);

    let mut at = 19;
    let mut millis = 0i64;
    if b.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        while b.get(at).is_some_and(u8::is_ascii_digit) {
            if at - start < 3 {
                millis = millis * 10 + i64::from(b[at] - b'0');
            }
            at += 1;
        }
        if at == start {
            return None;
        }
        for _ in (at - start)..3 {
            millis *= 10;
        }
    }

    let offset_secs = match b.get(at)? {
        b'Z' | b'z' if at + 1 == b.len() => 0,
        sign @ (b'+' | b'-') => {
            let oh = digits(b, at + 1, 2)?;
            let om = if b.get(at + 3) == Some(&b':') {
                if at + 6 != b.len() {
                    return None;
                }
                digits(b, at + 4, 2)?
            } else {
                if at + 5 != b.len() {
                    return None;
                }
                digits(b, at + 3, 2)?
            };
            let magnitude = oh * 3600 + om * 60;
            if *sign == b'+' { magnitude } else { -magnitude }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    Some(secs * 1000 + millis)
}

/// Start of the local calendar day containing `ts_ms`, as unix milliseconds.
/// `utc_offset_minutes` is local time minus UTC (`+60` for CET).
#[must_use]
pub fn local_day_start_ms(ts_ms: i64, utc_offset_minutes: i32) -> i64 {
    let offset = i64::from(utc_offset_minutes) * MS_PER_MINUTE;
    (ts_ms + offset).div_euclid(MS_PER_DAY) * MS_PER_DAY - offset
}

/// `YYYY-MM-DD` label of the local calendar day containing `ts_ms`.
#[must_use]
pub fn local_day_label(ts_ms: i64, utc_offset_minutes: i32) -> String {
    let offset = i64::from(utc_offset_minutes) * MS_PER_MINUTE;
    let (y, m, d) = civil_from_days((ts_ms + offset).div_euclid(MS_PER_DAY));
    format!("{y:04}-{m:02}-{d:02}")
}

/// A local date as people say it: `2 Dec`, or `2 Dec 2025` when its year is
/// not the year of `now_ms`.
#[must_use]
pub fn short_day_label(ts_ms: i64, now_ms: i64, utc_offset_minutes: i32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let offset = i64::from(utc_offset_minutes) * MS_PER_MINUTE;
    let (y, m, d) = civil_from_days((ts_ms + offset).div_euclid(MS_PER_DAY));
    let (now_y, _, _) = civil_from_days((now_ms + offset).div_euclid(MS_PER_DAY));
    let month = MONTHS[(m - 1).clamp(0, 11) as usize];
    if y == now_y {
        format!("{d} {month}")
    } else {
        format!("{d} {month} {y}")
    }
}

/// Local time as the frontend sees it: the UTC offset in force at each
/// instant, from a list of `(from unix ms, offset minutes)` transitions the
/// frontend computes with the JS engine's timezone database (the backend
/// has none). Days are bucketed by each record's own local date, so a week
/// that spans a daylight-saving change still has its days start at local
/// midnight. Before the first transition its offset applies; after the
/// last, the last one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalClock {
    /// Sorted by instant, no two neighbours with the same offset; never empty.
    transitions: Vec<(i64, i32)>,
}

impl Default for LocalClock {
    fn default() -> Self {
        Self::fixed(0)
    }
}

impl LocalClock {
    /// One offset for all time.
    #[must_use]
    pub fn fixed(utc_offset_minutes: i32) -> Self {
        Self {
            transitions: vec![(i64::MIN, utc_offset_minutes)],
        }
    }

    /// From `(from unix ms, offset minutes)` pairs in any order; offsets
    /// outside ±14 h are dropped. `fallback` applies when nothing usable is
    /// left.
    #[must_use]
    pub fn from_transitions(mut transitions: Vec<(i64, i32)>, fallback: i32) -> Self {
        transitions.retain(|(_, off)| (-14 * 60..=14 * 60).contains(off));
        transitions.sort_by_key(|(at, _)| *at);
        let mut out: Vec<(i64, i32)> = Vec::with_capacity(transitions.len());
        for (at, off) in transitions {
            match out.last_mut() {
                Some(last) if last.0 == at => last.1 = off,
                Some(last) if last.1 == off => {}
                _ => out.push((at, off)),
            }
        }
        match out.first_mut() {
            Some(first) => {
                first.0 = i64::MIN;
                Self { transitions: out }
            }
            None => Self::fixed(fallback),
        }
    }

    /// Local time minus UTC at `ts_ms`, in minutes.
    #[must_use]
    pub fn offset_at(&self, ts_ms: i64) -> i32 {
        let i = self.transitions.partition_point(|(at, _)| *at <= ts_ms);
        self.transitions[i.saturating_sub(1)].1
    }

    fn offset_ms(&self, ts_ms: i64) -> i64 {
        i64::from(self.offset_at(ts_ms)) * MS_PER_MINUTE
    }

    /// Local calendar day of `ts_ms`, as days since 1970-01-01.
    #[must_use]
    pub fn day_number(&self, ts_ms: i64) -> i64 {
        (ts_ms + self.offset_ms(ts_ms)).div_euclid(MS_PER_DAY)
    }

    /// Unix ms of local midnight starting local day `day`.
    #[must_use]
    pub fn day_start(&self, day: i64) -> i64 {
        let midnight = day * MS_PER_DAY;
        // The offset at midnight is not known before midnight is: guess
        // with the offset a few hours later, then settle on the one in force.
        let guess = midnight - self.offset_ms(midnight);
        midnight - self.offset_ms(guess)
    }

    /// Start of the local day containing `ts_ms`.
    #[must_use]
    pub fn day_start_ms(&self, ts_ms: i64) -> i64 {
        self.day_start(self.day_number(ts_ms))
    }

    /// `YYYY-MM-DD` of local day `day`.
    #[must_use]
    pub fn day_label(day: i64) -> String {
        let (y, m, d) = civil_from_days(day);
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// `2026-12-01T09:52:00.661Z` for a unix-ms instant (UTC).
#[must_use]
pub fn format_rfc3339_ms(ts_ms: i64) -> String {
    let days = ts_ms.div_euclid(MS_PER_DAY);
    let rem = ts_ms.rem_euclid(MS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let (hour, rem) = (rem / MS_PER_HOUR, rem % MS_PER_HOUR);
    let (minute, rem) = (rem / MS_PER_MINUTE, rem % MS_PER_MINUTE);
    let (second, millis) = (rem / 1000, rem % 1000);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Current wall-clock time in unix milliseconds.
#[must_use]
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Unix milliseconds of a file's modification time (0 when unreadable).
#[must_use]
pub fn system_time_ms(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn parses_utc_with_millis() {
        // 2026-12-01T09:52:00.661Z — a real Claude Code `timestamp`.
        assert_eq!(
            parse_rfc3339_ms("2026-12-01T09:52:00.661Z"),
            Some(1_796_118_720_661)
        );
    }

    #[test]
    fn parses_epoch_and_offsets() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_rfc3339_ms("1969-12-31T23:00:00-0100"), Some(0));
        // Fractions longer than milliseconds truncate; shorter ones scale.
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00.123456Z"), Some(123));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00.5Z"), Some(500));
        // Leap day.
        assert_eq!(
            parse_rfc3339_ms("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
    }

    #[test]
    fn rejects_garbage() {
        for bad in [
            "",
            "yesterday",
            "2026-13-01T00:00:00Z",
            "2026-12-01T00:00:00",
            "2026-12-01T00:00:00.Z",
            "2026-12-01 00:00Zjunk",
            "2026-12-01T00:00:00+01:00junk",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn local_day_boundaries_follow_the_offset() {
        let ts = parse_rfc3339_ms("2026-12-01T23:30:00Z").unwrap();
        // UTC: still Dec 1.
        assert_eq!(local_day_label(ts, 0), "2026-12-01");
        assert_eq!(
            local_day_start_ms(ts, 0),
            parse_rfc3339_ms("2026-12-01T00:00:00Z").unwrap()
        );
        // CET (+60): already Dec 2, which started at 23:00 UTC.
        assert_eq!(local_day_label(ts, 60), "2026-12-02");
        assert_eq!(
            local_day_start_ms(ts, 60),
            parse_rfc3339_ms("2026-12-01T23:00:00Z").unwrap()
        );
        // US Pacific (-480): Dec 1, starting 08:00 UTC.
        assert_eq!(local_day_label(ts, -480), "2026-12-01");
        assert_eq!(
            local_day_start_ms(ts, -480),
            parse_rfc3339_ms("2026-12-01T08:00:00Z").unwrap()
        );
    }

    #[test]
    fn short_day_label_formats() {
        let at = |s: &str| parse_rfc3339_ms(s).unwrap();
        let now = at("2026-12-04T12:00:00Z");
        assert_eq!(short_day_label(at("2026-12-02T10:00:00Z"), now, 0), "2 Dec");
        assert_eq!(
            short_day_label(at("2026-01-31T10:00:00Z"), now, 0),
            "31 Jan"
        );
        assert_eq!(
            short_day_label(at("2025-12-02T10:00:00Z"), now, 0),
            "2 Dec 2025"
        );
        // The local day, not the UTC one: 23:30 UTC is already the 3rd in CET.
        assert_eq!(
            short_day_label(at("2026-12-02T23:30:00Z"), now, 60),
            "3 Dec"
        );
        assert_eq!(
            short_day_label(at("2026-12-03T05:00:00Z"), now, -480),
            "2 Dec"
        );
        // New Year's Eve in UTC is already next year in Tokyo.
        let new_year = at("2026-12-31T20:00:00Z");
        assert_eq!(short_day_label(new_year, now, 0), "31 Dec");
        assert_eq!(short_day_label(new_year, now, 540), "1 Jan 2027");
    }

    /// Europe/Berlin around the end of summer time 2026 (Sun 25 Oct, 03:00
    /// CEST → 02:00 CET, i.e. 01:00 UTC).
    pub(crate) fn berlin_autumn_2026() -> LocalClock {
        let switch = parse_rfc3339_ms("2026-10-25T01:00:00Z").unwrap();
        LocalClock::from_transitions(vec![(switch, 60), (0, 120)], 0)
    }

    #[test]
    fn local_clock_follows_a_daylight_saving_change() {
        let clock = berlin_autumn_2026();
        let at = |s: &str| parse_rfc3339_ms(s).unwrap();
        assert_eq!(clock.offset_at(at("2026-10-25T00:59:59Z")), 120);
        assert_eq!(clock.offset_at(at("2026-10-25T01:00:00Z")), 60);
        // 00:30 CEST on the 25th belongs to the 25th, not (as a fixed +60
        // would have it) to the 24th.
        let early = at("2026-10-24T22:30:00Z");
        assert_eq!(LocalClock::day_label(clock.day_number(early)), "2026-10-25");
        assert_eq!(
            LocalClock::day_label(LocalClock::fixed(60).day_number(early)),
            "2026-10-24"
        );
        // Midnights: the 25th starts at 22:00 UTC (CEST) and lasts 25 h.
        let d25 = clock.day_number(early);
        assert_eq!(clock.day_start(d25), at("2026-10-24T22:00:00Z"));
        assert_eq!(clock.day_start(d25 + 1), at("2026-10-25T23:00:00Z"));
        assert_eq!(clock.day_start_ms(early), at("2026-10-24T22:00:00Z"));
        // Spring forward: 29 Mar 2026, 01:00 UTC; the 29th lasts 23 h.
        let spring =
            LocalClock::from_transitions(vec![(0, 60), (at("2026-03-29T01:00:00Z"), 120)], 0);
        let d29 = spring.day_number(at("2026-03-29T12:00:00Z"));
        assert_eq!(spring.day_start(d29), at("2026-03-28T23:00:00Z"));
        assert_eq!(spring.day_start(d29 + 1), at("2026-03-29T22:00:00Z"));
    }

    #[test]
    fn local_clock_cleans_its_input() {
        let c = LocalClock::from_transitions(vec![(5, 60), (1, 60), (9, 9_999), (7, 120)], 0);
        assert_eq!(c.transitions, [(i64::MIN, 60), (7, 120)]);
        assert_eq!(
            LocalClock::from_transitions(Vec::new(), 30),
            LocalClock::fixed(30)
        );
        assert_eq!(LocalClock::fixed(-480).offset_at(0), -480);
    }

    #[test]
    fn formats_round_trip() {
        for ms in [0, 1_796_118_720_661, 1_709_164_800_000, 86_399_999] {
            assert_eq!(parse_rfc3339_ms(&format_rfc3339_ms(ms)), Some(ms));
        }
        assert_eq!(
            format_rfc3339_ms(1_796_118_720_661),
            "2026-12-01T09:52:00.661Z"
        );
    }

    #[test]
    fn civil_round_trip() {
        for days in [-1_000_000, -1, 0, 1, 19_000, 20_423, 2_000_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }
}
