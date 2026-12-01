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
mod tests {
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
