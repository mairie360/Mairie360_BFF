//! Dates of the calendar: the instance time zone, the `from`..`to` query range, the Calendar API windows and the
//! event id of the path. Users type wall-clock times in the time zone of their town hall while Calendar API stores UTC
//! instants: the conversion itself is the lib's (`dates`), this module only applies the instance time zone.

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use mairie360_bffs_lib::dates::{
    add_days, month_bounds, utc_to_wall_clock, wall_clock_to_utc, zoned_today, PARIS_TIME_ZONE,
};
use mairie360_bffs_lib::{HttpError, HttpResult};

/// Longest `from`..`to` span a read accepts, in days: three years (plus a leap day), the window the messaging module
/// reads its business references over.
pub const MAX_DATE_RANGE_DAYS: i64 = 3 * 365 + 1;

/// Days covered by one `GET /api/v1/calendar` call. Calendar API refuses a period wider than 366 days; a window of
/// 365 local days stays below it whatever the DST shifts.
pub const CALENDAR_API_WINDOW_DAYS: i64 = 365;

/// Largest integer a JavaScript number holds exactly: the event ids the Express BFF accepted.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Time zone of the instance: `CALENDAR_TIME_ZONE` (IANA name, any case), Europe/Paris by default.
///
/// # Errors
/// 500 when the variable names no time zone, as the Express BFF failed on its first conversion.
pub fn calendar_time_zone() -> HttpResult<Tz> {
    let configured = std::env::var("CALENDAR_TIME_ZONE").unwrap_or_default();
    let configured = configured.trim();
    if configured.is_empty() {
        return Ok(PARIS_TIME_ZONE);
    }
    configured
        .parse::<Tz>()
        .ok()
        .or_else(|| {
            chrono_tz::TZ_VARIANTS
                .iter()
                .copied()
                .find(|tz| tz.name().eq_ignore_ascii_case(configured))
        })
        .ok_or_else(|| HttpError::new(500).cause("CALENDAR_TIME_ZONE is not an IANA time zone"))
}

/// UTC instant of a wall-clock `date` and `time` in `tz`.
///
/// # Errors
/// 500 when the date or the time cannot be read (the request validation keeps them out).
pub fn to_utc(date: &str, time: &str, tz: Tz) -> HttpResult<String> {
    wall_clock_to_utc(date, time, tz)
        .ok_or_else(|| HttpError::new(500).cause("unreadable wall-clock date or time"))
}

/// Wall-clock date and time shown in `tz` at an instant returned by Calendar API.
#[must_use]
pub fn to_wall_clock(instant: &str, tz: Tz) -> (String, String) {
    utc_to_wall_clock(instant, tz)
}

/// The current month (first and last day) in `tz`, whatever the container time zone.
#[must_use]
pub fn default_date_range(now: DateTime<Utc>, tz: Tz) -> (String, String) {
    let today = zoned_today(now, tz);
    month_bounds(&today).unwrap_or((today.clone(), today))
}

/// A query parameter as Express' simple parser gives it: absent, one value, or several (a repeated key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryValue {
    Absent,
    One(String),
    Many,
}

impl QueryValue {
    /// The value of `key` in the query string `query`.
    #[must_use]
    pub fn of(query: &str, key: &str) -> Self {
        let pairs: Vec<(String, String)> = query_pairs(query);
        let mut values = pairs.into_iter().filter(|(name, _)| name == key);
        match (values.next(), values.next()) {
            (None, _) => Self::Absent,
            (Some((_, value)), None) => Self::One(value),
            (Some(_), Some(_)) => Self::Many,
        }
    }

    /// `self`, or `default` when the key is absent.
    #[must_use]
    pub fn or(self, default: String) -> Self {
        match self {
            Self::Absent => Self::One(default),
            other => other,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::One(value) => Some(value.as_str()),
            _ => None,
        }
    }
}

/// The decoded `key=value` pairs of a query string (`+` is a space), in order.
fn query_pairs(query: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// True for a real calendar day written `YYYY-MM-DD`.
#[must_use]
pub fn is_query_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
        && NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

/// The validated `from`..`to` range of a read: both `YYYY-MM-DD`, `from` not after `to`, at most
/// [`MAX_DATE_RANGE_DAYS`] apart.
///
/// # Errors
/// 400 naming the broken rule, before any upstream call.
pub fn parse_date_range(from: &QueryValue, to: &QueryValue) -> HttpResult<(String, String)> {
    let (Some(from), Some(to)) = (from.as_str(), to.as_str()) else {
        return Err(not_dates());
    };
    if !is_query_date(from) || !is_query_date(to) {
        return Err(not_dates());
    }
    if from > to {
        return Err(HttpError::bad_request(
            "The from date must not be after the to date.",
        ));
    }
    if add_days(from, MAX_DATE_RANGE_DAYS).is_some_and(|last| last.as_str() < to) {
        return Err(HttpError::bad_request(format!(
            "The from and to dates must be at most {MAX_DATE_RANGE_DAYS} days apart."
        )));
    }
    Ok((from.to_owned(), to.to_owned()))
}

fn not_dates() -> HttpError {
    HttpError::bad_request("The from and to parameters must be YYYY-MM-DD dates.")
}

/// `from`..`to` (inclusive days) as consecutive windows of at most [`CALENDAR_API_WINDOW_DAYS`] days.
#[must_use]
pub fn split_date_range(from: &str, to: &str) -> Vec<(String, String)> {
    let mut windows = Vec::new();
    let mut start = from.to_owned();
    while start.as_str() <= to {
        let Some(end) = add_days(&start, CALENDAR_API_WINDOW_DAYS - 1) else {
            break;
        };
        let end = if end.as_str() < to {
            end
        } else {
            to.to_owned()
        };
        let Some(next) = add_days(&start, CALENDAR_API_WINDOW_DAYS) else {
            break;
        };
        windows.push((start, end));
        start = next;
    }
    windows
}

/// The event id of the path: a positive integer a JavaScript number holds exactly, otherwise `None`.
#[must_use]
pub fn parse_event_id(value: &str) -> Option<i64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id: u64 = value.parse().ok()?;
    if id == 0 || id > MAX_SAFE_INTEGER {
        return None;
    }
    i64::try_from(id).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn one(value: &str) -> QueryValue {
        QueryValue::One(value.to_owned())
    }

    fn pair(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    #[test]
    fn default_date_range_is_the_paris_month() {
        assert_eq!(
            default_date_range(at("2026-09-15T12:00:00Z"), PARIS_TIME_ZONE),
            pair("2026-09-01", "2026-09-30")
        );
        // 23:30Z on Sept 30 is already Oct 1 in Paris.
        assert_eq!(
            default_date_range(at("2026-09-30T23:30:00Z"), PARIS_TIME_ZONE),
            pair("2026-10-01", "2026-10-31")
        );
        assert_eq!(
            default_date_range(at("2028-02-15T00:30:00Z"), PARIS_TIME_ZONE),
            pair("2028-02-01", "2028-02-29")
        );
    }

    #[test]
    fn converts_wall_clocks_of_paris() {
        for (date, time, expected) in [
            ("2026-09-20", "14:00", "2026-09-20T12:00:00Z"),
            ("2026-12-20", "14:00", "2026-12-20T13:00:00Z"),
            ("2026-09-01", "00:00:00", "2026-08-31T22:00:00Z"),
            ("2026-09-30", "23:59:59", "2026-09-30T21:59:59Z"),
            ("2026-03-29", "02:30", "2026-03-29T01:30:00Z"),
        ] {
            assert_eq!(to_utc(date, time, PARIS_TIME_ZONE).unwrap(), expected);
        }
        for (instant, date, time) in [
            ("2026-09-20T12:00:00Z", "2026-09-20", "14:00"),
            ("2026-12-20T13:00:00Z", "2026-12-20", "14:00"),
            ("2026-09-20T23:15:00Z", "2026-09-21", "01:15"),
        ] {
            assert_eq!(to_wall_clock(instant, PARIS_TIME_ZONE), pair(date, time));
        }
        let stored = to_utc("2026-10-25", "09:45", PARIS_TIME_ZONE).unwrap();
        assert_eq!(
            to_wall_clock(&stored, PARIS_TIME_ZONE),
            pair("2026-10-25", "09:45")
        );
        assert_eq!(
            to_utc("x", "09:45", PARIS_TIME_ZONE).unwrap_err().status,
            500
        );
    }

    #[test]
    fn reads_query_dates() {
        for (value, expected) in [
            ("2026-09-01", true),
            ("2028-02-29", true),
            ("2026-02-29", false),
            ("2026-13-01", false),
            ("01-09-2026", false),
            ("2026-9-1", false),
            ("2026-09-01T00:00:00Z", false),
            ("", false),
        ] {
            assert_eq!(is_query_date(value), expected, "{value}");
        }
    }

    #[test]
    fn parses_date_ranges() {
        assert_eq!(
            parse_date_range(&one("2025-01-01"), &one("2027-12-31")).unwrap(),
            pair("2025-01-01", "2027-12-31")
        );
        assert_eq!(
            parse_date_range(&one("2026-01-01"), &one("2029-01-01")).unwrap(),
            pair("2026-01-01", "2029-01-01")
        );
        assert_eq!(MAX_DATE_RANGE_DAYS, 1096);
        let message =
            |from: &QueryValue, to: &QueryValue| parse_date_range(from, to).unwrap_err().message;
        assert_eq!(
            message(&one("2026-01-01"), &one("2029-01-02")),
            "The from and to dates must be at most 1096 days apart."
        );
        assert_eq!(
            message(&one("2026-09-30"), &one("2026-09-01")),
            "The from date must not be after the to date."
        );
        assert_eq!(
            message(&QueryValue::Many, &one("2026-09-30")),
            "The from and to parameters must be YYYY-MM-DD dates."
        );
        assert_eq!(
            message(&QueryValue::Absent, &one("2026-09-30")),
            "The from and to parameters must be YYYY-MM-DD dates."
        );
    }

    #[test]
    fn reads_query_values_like_express() {
        assert_eq!(
            QueryValue::of("from=2026-09-01&to=x", "from"),
            one("2026-09-01")
        );
        assert_eq!(QueryValue::of("from=a&from=b", "from"), QueryValue::Many);
        assert_eq!(QueryValue::of("to=x", "from"), QueryValue::Absent);
        assert_eq!(QueryValue::of("from=", "from"), one(""));
        assert_eq!(QueryValue::of("from=a+b%2C", "from"), one("a b,"));
        assert_eq!(QueryValue::Absent.or("d".into()), one("d"));
        assert_eq!(QueryValue::Many.or("d".into()), QueryValue::Many);
    }

    #[test]
    fn splits_ranges_into_calendar_api_windows() {
        assert_eq!(CALENDAR_API_WINDOW_DAYS, 365);
        assert_eq!(
            split_date_range("2026-09-01", "2026-09-30"),
            [pair("2026-09-01", "2026-09-30")]
        );
        assert_eq!(
            split_date_range("2026-09-01", "2026-09-01"),
            [pair("2026-09-01", "2026-09-01")]
        );
        assert_eq!(
            split_date_range("2025-01-01", "2025-12-31"),
            [pair("2025-01-01", "2025-12-31")]
        );
        assert_eq!(
            split_date_range("2028-01-01", "2028-12-31"),
            [
                pair("2028-01-01", "2028-12-30"),
                pair("2028-12-31", "2028-12-31")
            ]
        );
        assert_eq!(
            split_date_range("2025-01-01", "2027-12-31"),
            [
                pair("2025-01-01", "2025-12-31"),
                pair("2026-01-01", "2026-12-31"),
                pair("2027-01-01", "2027-12-31")
            ]
        );
        assert_eq!(split_date_range("2026-01-01", "2029-01-01").len(), 4);
    }

    #[test]
    fn parses_event_ids() {
        for (value, expected) in [
            ("5", Some(5)),
            ("0", None),
            ("1.5", None),
            ("-3", None),
            ("abc", None),
            ("9007199254740993", None),
            ("9007199254740991", Some(9_007_199_254_740_991)),
            ("", None),
        ] {
            assert_eq!(parse_event_id(value), expected, "{value}");
        }
    }

    #[test]
    fn reads_the_instance_time_zone() {
        // Only this unit test reads CALENDAR_TIME_ZONE.
        temp_env::with_var("CALENDAR_TIME_ZONE", None::<&str>, || {
            assert_eq!(calendar_time_zone().unwrap(), PARIS_TIME_ZONE);
        });
        temp_env::with_var("CALENDAR_TIME_ZONE", Some(" america/new_york "), || {
            assert_eq!(calendar_time_zone().unwrap(), chrono_tz::America::New_York);
        });
        temp_env::with_var("CALENDAR_TIME_ZONE", Some("Mars/Olympus"), || {
            assert_eq!(calendar_time_zone().unwrap_err().status, 500);
        });
    }
}
