//! Due dates: the fronts' date pickers send a date alone (`2026-11-05`) while Project API stores a date-time. The BFF
//! accepts both and always sends Project API a full UTC date-time.
//!
//! The date-times are read like JavaScript's `Date.parse` reads ISO 8601 (the grammar of ECMAScript's date-time
//! string format): a day from 1 to 31 rolls over into the next month (`2026-02-30` is the 2nd of March) and `24:00` is
//! the next midnight.

use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, Utc};

/// A number of exactly `len` ASCII digits at the start of `text`, and the rest.
fn digits(text: &str, len: usize) -> Option<(i64, &str)> {
    let head = text.get(..len)?;
    if !head.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((head.parse().ok()?, &text[len..]))
}

/// Milliseconds since the epoch of a date of the ECMAScript date-time string format, `None` when JavaScript's
/// `Date.parse` answers `NaN` for it. A date-time without an offset is read as UTC (the BFF runs in UTC).
#[must_use]
pub fn parse_js_iso(text: &str) -> Option<i64> {
    let (year, rest) = match text.as_bytes().first()? {
        sign @ (b'+' | b'-') => {
            let (value, rest) = digits(&text[1..], 6)?;
            if *sign == b'-' && value == 0 {
                return None;
            }
            (if *sign == b'-' { -value } else { value }, rest)
        }
        _ => digits(text, 4)?,
    };
    let (month, rest, month_given) = match rest.strip_prefix('-') {
        Some(rest) => {
            let (month, rest) = digits(rest, 2)?;
            (month, rest, true)
        }
        None => (1, rest, false),
    };
    let (day, rest) = match rest.strip_prefix('-') {
        Some(rest) if month_given => digits(rest, 2)?,
        Some(_) => return None,
        None => (1, rest),
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, u32::try_from(month).ok()?, 1)?
        .checked_add_signed(Duration::days(day - 1))?;
    let mut millis = date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis();
    if rest.is_empty() {
        return Some(millis);
    }
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let (hour, rest) = digits(rest, 2)?;
    let (minute, rest) = digits(rest.strip_prefix(':')?, 2)?;
    let (second, rest) = match rest.strip_prefix(':') {
        Some(rest) => digits(rest, 2)?,
        None => (0, rest),
    };
    let (fraction, rest) = match (second, rest.strip_prefix('.')) {
        (_, Some(rest)) => {
            let count = rest.bytes().take_while(u8::is_ascii_digit).count();
            if count == 0 {
                return None;
            }
            let padded = format!("{:0<3}", &rest[..count.min(3)]);
            (padded.parse::<i64>().ok()?, &rest[count..])
        }
        _ => (0, rest),
    };
    if hour > 24
        || minute > 59
        || second > 59
        || (hour == 24 && (minute, second, fraction) != (0, 0, 0))
    {
        return None;
    }
    let offset = match rest.as_bytes().first() {
        None | Some(b'Z' | b'z') if rest.len() <= 1 => 0,
        Some(sign @ (b'+' | b'-')) => {
            let (hours, tail) = digits(&rest[1..], 2)?;
            let (minutes, tail) = digits(tail.strip_prefix(':')?, 2)?;
            if !tail.is_empty() || hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 60 + minutes;
            if *sign == b'+' {
                offset
            } else {
                -offset
            }
        }
        _ => return None,
    };
    millis += ((hour * 60 + minute - offset) * 60 + second) * 1000 + fraction;
    Some(millis)
}

/// `Date.prototype.toISOString` of a time in milliseconds since the epoch.
#[must_use]
pub fn to_iso(millis: i64) -> Option<String> {
    use chrono::Datelike;
    let instant = DateTime::<Utc>::from_timestamp_millis(millis)?;
    let year = instant.year();
    let rest = instant.format("-%m-%dT%H:%M:%S%.3fZ");
    Some(if (0..=9999).contains(&year) {
        format!("{year:04}{rest}")
    } else {
        // Outside 0000-9999, JavaScript writes the year on six digits with its sign.
        let sign = if year < 0 { '-' } else { '+' };
        format!("{sign}{:06}{rest}", year.unsigned_abs())
    })
}

/// `new Date(text).toISOString()` for a value `Date.parse` reads, `None` for `NaN`.
#[must_use]
pub fn js_date_to_iso(text: &str) -> Option<String> {
    parse_js_iso(text).and_then(to_iso)
}

fn is_date_only(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(index, b)| {
            if index == 4 || index == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Midnight UTC of a `YYYY-MM-DD` day, or `None` when it is not a real calendar day (`2026-02-30`).
fn date_only_to_iso(text: &str) -> Option<String> {
    if !is_date_only(text) {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    js_date_to_iso(text)
}

/// `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})$`
fn is_date_time(text: &str) -> bool {
    let Some((date, time)) = text.split_once('T') else {
        return false;
    };
    if !is_date_only(date) {
        return false;
    }
    let (clock, zone) = if let Some(clock) = time.strip_suffix('Z') {
        (clock, "")
    } else if time.len() > 6 && matches!(time.as_bytes()[time.len() - 6], b'+' | b'-') {
        let (clock, zone) = time.split_at(time.len() - 6);
        (clock, &zone[1..])
    } else {
        return false;
    };
    let zone_ok = zone.is_empty()
        || (zone.len() == 5
            && zone.as_bytes()[2] == b':'
            && zone
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit()));
    let two = |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
    let mut parts = clock.splitn(3, ':');
    let (Some(hours), Some(minutes)) = (parts.next(), parts.next()) else {
        return false;
    };
    let seconds_ok = parts.next().is_none_or(|seconds| {
        let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
        two(whole) && !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit())
    });
    zone_ok && two(hours) && two(minutes) && seconds_ok
}

fn date_time_to_iso(text: &str) -> Option<String> {
    if is_date_time(text) {
        js_date_to_iso(text)
    } else {
        None
    }
}

/// A due date the BFF accepts: empty (none), a date alone or an ISO 8601 date-time.
#[must_use]
pub fn is_due_date(text: &str) -> bool {
    text.is_empty() || date_only_to_iso(text).is_some() || date_time_to_iso(text).is_some()
}

/// The date-time to send Project API for a due date accepted by [`is_due_date`], `None` when it is empty.
#[must_use]
pub fn to_backend_due_date(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    date_only_to_iso(text).or_else(|| date_time_to_iso(text))
}

/// The day Project API records as the deadline of a project (`YYYY-MM-DD`): a date-time keeps the day it was written
/// for (`2027-06-30T00:00:00+02:00` is the 30th), not its UTC day. `None` when empty.
#[must_use]
pub fn to_backend_deadline(text: &str) -> Option<String> {
    let day = text.get(..10).unwrap_or(text);
    date_only_to_iso(day).map(|_| day.to_owned())
}

/// The project due date the contract returns for a recorded deadline: midnight UTC of that day.
#[must_use]
pub fn deadline_to_iso(deadline: &str) -> String {
    format!("{deadline}T00:00:00.000Z")
}

/// A milestone day: `YYYY-MM-DD` and a real calendar day.
#[must_use]
pub fn is_milestone_day(text: &str) -> bool {
    date_only_to_iso(text).is_some()
}

/// The current time as `toISOString` writes it.
#[must_use]
pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_like_javascript() {
        for (text, expected) in [
            ("2026-02-31T00:00Z", Some("2026-03-03T00:00:00.000Z")),
            ("2026-04-31", Some("2026-05-01T00:00:00.000Z")),
            ("2026-01-32", None),
            ("2026-00-10", None),
            ("2026-01-01T24:00:00Z", Some("2026-01-02T00:00:00.000Z")),
            ("2026-01-01T24:01:00Z", None),
            ("2026-01-01T23:60:00Z", None),
            (
                "2026-01-01T10:00:00.123456789Z",
                Some("2026-01-01T10:00:00.123Z"),
            ),
            (
                "2026-01-01T10:00:00.5+02:00",
                Some("2026-01-01T08:00:00.500Z"),
            ),
            ("2026-01-01T10:00+14:00", Some("2025-12-31T20:00:00.000Z")),
            ("2026-01-01T10:00+24:00", None),
            ("+002026-01-01", Some("2026-01-01T00:00:00.000Z")),
            ("-000000-01-01", None),
            ("2026-01-01 10:00Z", Some("2026-01-01T10:00:00.000Z")),
            ("2026-01-01t10:00z", Some("2026-01-01T10:00:00.000Z")),
            ("2026-01", Some("2026-01-01T00:00:00.000Z")),
            ("2026", Some("2026-01-01T00:00:00.000Z")),
            ("2026-01-01T10Z", None),
            ("not-a-date", None),
            ("", None),
            ("-000001-01-01", Some("-000001-01-01T00:00:00.000Z")),
        ] {
            assert_eq!(js_date_to_iso(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn accepts_the_due_dates_of_the_contract() {
        assert!(is_due_date(""));
        assert!(is_due_date("2026-11-05"));
        assert!(is_due_date("2026-11-05T10:00:00.5+02:00"));
        assert!(!is_due_date("2026-02-30"));
        assert!(!is_due_date("2026-11-05T10:00:00"));
        assert!(!is_due_date("2026-11-05 10:00Z"));
        assert_eq!(
            to_backend_due_date("2026-11-05").as_deref(),
            Some("2026-11-05T00:00:00.000Z")
        );
        assert_eq!(
            to_backend_due_date("2026-02-31T00:00Z").as_deref(),
            Some("2026-03-03T00:00:00.000Z")
        );
        assert_eq!(
            to_backend_deadline("2027-06-30T00:00:00+02:00").as_deref(),
            Some("2027-06-30")
        );
        assert_eq!(to_backend_deadline(""), None);
        assert!(is_milestone_day("0000-01-01"));
        assert!(!is_milestone_day("2026-1-01"));
    }
}
