//! Occurrences of the Calendar API events, as the dashboard shows them: the next repetition of a recurring event (an
//! occurrence already over is left out) and the number of occurrences starting during the Europe/Paris month.

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use mairie360_bffs_lib::dates::{
    add_days, month_bounds, paris_date, parse_instant, utc_to_wall_clock, wall_clock_to_utc,
    PARIS_TIME_ZONE,
};

/// Repetition rule of a Calendar API event (`EventView.recurrence`), as the dashboard reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recurrence {
    pub frequency: String,
    pub interval: f64,
    pub days_of_week: Option<Vec<f64>>,
    pub ends_on: Option<String>,
}

/// An event of Calendar API `GET /api/v1/calendar`: `start` / `end` are the UTC instants of the series' first
/// occurrence.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CalendarSeries {
    pub start: String,
    pub end: String,
    pub recurrence: Option<Recurrence>,
}

/// Start of an occurrence on the Europe/Paris wall clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub date: String,
    pub time: String,
}

/// A Paris month or window: first and last day, inclusive (`YYYY-MM-DD`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    pub from: String,
    pub to: String,
}

fn day(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

/// Days from `earlier` to `later`.
fn day_diff(later: &str, earlier: &str) -> Option<i64> {
    Some((day(later)? - day(earlier)?).num_days())
}

/// 0 = Sunday ... 6 = Saturday, like `days_of_week`.
fn week_day(date: &str) -> Option<u32> {
    day(date).map(|day| day.weekday().num_days_from_sunday())
}

fn monday_of(date: &str) -> Option<String> {
    let week_day = i64::from(week_day(date)?);
    add_days(date, if week_day == 0 { -6 } else { 1 - week_day })
}

fn month_diff(later: &str, earlier: &str) -> Option<i64> {
    let year_month = |date: &str| -> Option<(i64, i64)> {
        Some((date.get(..4)?.parse().ok()?, date.get(5..7)?.parse().ok()?))
    };
    let (later_year, later_month) = year_month(later)?;
    let (earlier_year, earlier_month) = year_month(earlier)?;
    Some((later_year - earlier_year) * 12 + later_month - earlier_month)
}

/// `value % interval === 0` in JavaScript (a NaN never is).
#[allow(clippy::cast_precision_loss)]
fn multiple_of(value: Option<i64>, interval: f64) -> bool {
    value.is_some_and(|value| (value as f64) % interval == 0.0)
}

/// Whether a repetition of the series starts on `date` (a Paris day not before the first one), with the rule the
/// calendar front and Calendar API apply: every `interval` days; every `interval` weeks counted from the Monday of the
/// first week, on `days_of_week` (the first day's weekday when empty); every `interval` months on the same day of the
/// month (a month without that day has none). `ends_on` is the last day, inclusive.
fn starts_on(date: &str, first: &str, rule: &Recurrence) -> bool {
    if let Some(ends_on) = rule
        .ends_on
        .as_deref()
        .filter(|ends_on| !ends_on.is_empty())
    {
        let last: String = ends_on.chars().take(10).collect();
        if date > last.as_str() {
            return false;
        }
    }
    let interval = rule.interval.max(1.0);
    match rule.frequency.as_str() {
        "daily" => multiple_of(day_diff(date, first), interval),
        "weekly" => {
            let days = match &rule.days_of_week {
                Some(days) if !days.is_empty() => days.clone(),
                _ => week_day(first).map(f64::from).into_iter().collect(),
            };
            let weeks = monday_of(date)
                .zip(monday_of(first))
                .and_then(|(monday, first_monday)| day_diff(&monday, &first_monday))
                .map(|days| days / 7);
            multiple_of(weeks, interval)
                && week_day(date).is_some_and(|week_day| days.contains(&f64::from(week_day)))
        }
        "monthly" => {
            multiple_of(month_diff(date, first), interval) && date.get(8..) == first.get(8..)
        }
        _ => false,
    }
}

/// The first occurrence of `event` not finished at `now` and starting by `last_day` (a Paris day), or `None`.
/// Calendar API lists a recurring event once, with the start of its series, as soon as its rule overlaps the period:
/// the dashboard shows the next repetition instead, and leaves out the occurrences already over.
#[must_use]
pub fn next_occurrence(
    event: &CalendarSeries,
    last_day: &str,
    now: DateTime<Utc>,
) -> Option<Occurrence> {
    let (start_date, start_time) = utc_to_wall_clock(&event.start, PARIS_TIME_ZONE);
    let (end_date, end_time) = utc_to_wall_clock(&event.end, PARIS_TIME_ZONE);
    let span = day_diff(&end_date, &start_date).unwrap_or(0).max(0);
    let not_over = |date: &str| {
        add_days(date, span)
            .and_then(|last| wall_clock_to_utc(&last, &end_time, PARIS_TIME_ZONE))
            .and_then(|instant| parse_instant(&instant))
            .is_some_and(|end| end > now)
    };

    if not_over(&start_date) {
        return (start_date.as_str() <= last_day).then_some(Occurrence {
            date: start_date,
            time: start_time,
        });
    }
    let rule = event.recurrence.as_ref()?;
    // An occurrence still running started at most `span` days before today.
    let from = add_days(&paris_date(now), -span)?;
    // Ordered YYYY-MM-DD strings: the loop runs over at most the dashboard window plus the event span.
    let mut date = if from > start_date {
        from
    } else {
        add_days(&start_date, 1)?
    };
    while date.as_str() <= last_day {
        if starts_on(&date, &start_date, rule) && not_over(&date) {
            return Some(Occurrence {
                date,
                time: start_time,
            });
        }
        date = add_days(&date, 1)?;
    }
    None
}

/// First and last day of the Europe/Paris calendar month holding `now`.
#[must_use]
pub fn paris_month(now: DateTime<Utc>) -> Period {
    let today = paris_date(now);
    let (from, to) = month_bounds(&today).unwrap_or_else(|| (today.clone(), today));
    Period { from, to }
}

/// How many occurrences of `event` start between `from` and `to` (Paris days, inclusive), recurring ones expanded with
/// the same rule as [`next_occurrence`]. The calendar front counts its month view the same way: one per start day,
/// past or not; an occurrence that started before `from` is not counted.
#[must_use]
pub fn count_occurrences(event: &CalendarSeries, period: &Period) -> u64 {
    let (first, _) = utc_to_wall_clock(&event.start, PARIS_TIME_ZONE);
    let mut count = u64::from(first >= period.from && first <= period.to);
    let Some(rule) = &event.recurrence else {
        return count;
    };
    // Ordered YYYY-MM-DD strings: at most one month of days.
    let mut date = if period.from > first {
        Some(period.from.clone())
    } else {
        add_days(&first, 1)
    };
    while let Some(current) = date.filter(|current| *current <= period.to) {
        if starts_on(&current, &first, rule) {
            count += 1;
        }
        date = add_days(&current, 1);
    }
    count
}

/// The `start` / `end` query of a Calendar API read covering the Paris days of `period`. Between 00:00 and 02:00 in
/// Paris, the UTC day is still the day before.
#[must_use]
pub fn calendar_query(period: &Period) -> Option<(String, String)> {
    Some((
        wall_clock_to_utc(&period.from, "00:00:00", PARIS_TIME_ZONE)?,
        wall_clock_to_utc(&period.to, "23:59:59", PARIS_TIME_ZONE)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(instant: &str) -> DateTime<Utc> {
        parse_instant(instant).unwrap()
    }

    fn rule(frequency: &str, interval: f64) -> Recurrence {
        Recurrence {
            frequency: frequency.to_owned(),
            interval,
            ..Recurrence::default()
        }
    }

    /// 09:00-10:00 in Paris (07:00Z-08:00Z in summer time) on `date`, ending on `end`.
    fn series(date: &str, recurrence: Option<Recurrence>, end: &str) -> CalendarSeries {
        CalendarSeries {
            start: format!("{date}T07:00:00Z"),
            end: format!("{end}T08:00:00Z"),
            recurrence,
        }
    }

    fn one(date: &str, recurrence: Option<Recurrence>) -> CalendarSeries {
        series(date, recurrence, date)
    }

    // Now is Wednesday 2026-10-14 at 12:00 in Paris (CEST); the dashboard window ends on 2026-11-13.
    fn next(event: &CalendarSeries) -> Option<Occurrence> {
        next_occurrence(event, "2026-11-13", at("2026-10-14T10:00:00Z"))
    }

    fn occurrence(date: &str, time: &str) -> Option<Occurrence> {
        Some(Occurrence {
            date: date.to_owned(),
            time: time.to_owned(),
        })
    }

    #[test]
    fn mair_563_a_weekly_event_appears_at_its_next_occurrence() {
        assert_eq!(
            next(&one("2026-10-01", Some(rule("weekly", 1.0)))),
            occurrence("2026-10-15", "09:00")
        );
        // Today's 09:00-10:00 is over at 12:00.
        assert_eq!(
            next(&one("2026-09-30", Some(rule("weekly", 1.0)))),
            occurrence("2026-10-21", "09:00")
        );
        let evening = CalendarSeries {
            start: "2026-09-30T16:00:00Z".into(),
            end: "2026-09-30T17:00:00Z".into(),
            recurrence: Some(rule("weekly", 1.0)),
        };
        assert_eq!(next(&evening), occurrence("2026-10-14", "18:00"));
        // Monday 09:00 to Thursday 10:00 every week: this week's runs until tomorrow.
        assert_eq!(
            next(&series(
                "2026-09-28",
                Some(rule("weekly", 1.0)),
                "2026-10-01"
            )),
            occurrence("2026-10-12", "09:00")
        );
    }

    #[test]
    fn mair_563_follows_every_rule() {
        let on_days = Recurrence {
            days_of_week: Some(vec![1.0, 5.0]),
            ..rule("weekly", 1.0)
        };
        for (recurrence, expected) in [
            (rule("weekly", 2.0), "2026-10-22"),
            (on_days, "2026-10-16"),
            (rule("daily", 3.0), "2026-10-17"),
            (rule("monthly", 1.0), "2026-11-08"),
        ] {
            assert_eq!(
                next(&one("2026-10-08", Some(recurrence.clone())))
                    .unwrap()
                    .date,
                expected,
                "{recurrence:?}"
            );
        }
        // No 2026-09-31: 2026-10-31 is the next one.
        assert_eq!(
            next(&one("2026-08-31", Some(rule("monthly", 1.0))))
                .unwrap()
                .date,
            "2026-10-31"
        );
        assert_eq!(next(&one("2026-10-01", Some(rule("yearly", 1.0)))), None);
    }

    #[test]
    fn mair_563_ended_series_and_one_off_events() {
        let ended = Recurrence {
            ends_on: Some("2026-10-13".into()),
            ..rule("weekly", 1.0)
        };
        assert_eq!(next(&one("2026-10-01", Some(ended))), None);
        assert_eq!(next(&one("2026-10-01", Some(rule("monthly", 3.0)))), None);
        let inclusive = Recurrence {
            ends_on: Some("2026-10-15".into()),
            ..rule("weekly", 1.0)
        };
        assert_eq!(
            next(&one("2026-10-01", Some(inclusive))).unwrap().date,
            "2026-10-15"
        );
        assert_eq!(
            next(&one("2026-10-20", None)),
            occurrence("2026-10-20", "09:00")
        );
        assert_eq!(next(&one("2026-10-14", None)), None);
        assert_eq!(next(&one("2026-10-10", None)), None);
        assert_eq!(
            next(&series("2026-10-13", None, "2026-10-15")),
            occurrence("2026-10-13", "09:00")
        );
    }

    #[test]
    fn mair_563_keeps_the_wall_clock_time_across_a_dst_change() {
        assert_eq!(
            next_occurrence(
                &one("2026-10-01", Some(rule("weekly", 1.0))),
                "2026-11-25",
                at("2026-10-26T12:00:00Z")
            ),
            occurrence("2026-10-29", "09:00")
        );
    }

    #[test]
    fn mair_1177_gives_the_paris_month() {
        for (now, from, to) in [
            ("2026-09-17T10:00:00Z", "2026-09-01", "2026-09-30"),
            ("2026-03-31T22:30:00Z", "2026-04-01", "2026-04-30"),
            ("2027-01-31T22:30:00Z", "2027-01-01", "2027-01-31"),
            ("2028-02-10T12:00:00Z", "2028-02-01", "2028-02-29"),
            ("2026-02-10T12:00:00Z", "2026-02-01", "2026-02-28"),
        ] {
            assert_eq!(
                paris_month(at(now)),
                Period {
                    from: from.into(),
                    to: to.into()
                },
                "{now}"
            );
        }
    }

    #[test]
    fn mair_1177_counts_the_occurrences_of_the_month() {
        let october = Period {
            from: "2026-10-01".into(),
            to: "2026-10-31".into(),
        };
        let count = |event: &CalendarSeries| count_occurrences(event, &october);
        assert_eq!(count(&one("2026-10-01", None)), 1);
        assert_eq!(count(&one("2026-10-31", None)), 1);
        assert_eq!(count(&one("2026-09-30", None)), 0);
        assert_eq!(count(&one("2026-11-01", None)), 0);
        let instants = |start: &str, end: &str| CalendarSeries {
            start: start.into(),
            end: end.into(),
            recurrence: None,
        };
        assert_eq!(
            count(&instants("2026-09-30T22:30:00Z", "2026-09-30T23:00:00Z")),
            1
        );
        assert_eq!(
            count(&instants("2026-10-31T23:30:00Z", "2026-10-31T23:45:00Z")),
            0
        );
        assert_eq!(count(&series("2026-09-29", None, "2026-10-02")), 0);
        let with = |recurrence: Recurrence, f: &dyn Fn(Recurrence) -> Recurrence| f(recurrence);
        for (first, recurrence, expected) in [
            ("2026-09-15", rule("daily", 1.0), 31),
            ("2026-10-01", rule("daily", 2.0), 16),
            ("2026-09-03", rule("weekly", 1.0), 5),
            (
                "2026-09-28",
                with(rule("weekly", 2.0), &|r| Recurrence {
                    days_of_week: Some(vec![1.0, 3.0]),
                    ..r
                }),
                4,
            ),
            ("2026-08-31", rule("monthly", 1.0), 1),
            ("2026-07-31", rule("monthly", 2.0), 0),
            (
                "2026-10-01",
                with(rule("daily", 1.0), &|r| Recurrence {
                    ends_on: Some("2026-10-10".into()),
                    ..r
                }),
                10,
            ),
            (
                "2026-09-01",
                with(rule("daily", 1.0), &|r| Recurrence {
                    ends_on: Some("2026-09-30".into()),
                    ..r
                }),
                0,
            ),
            ("2026-10-05", rule("yearly", 1.0), 1),
        ] {
            assert_eq!(
                count(&one(first, Some(recurrence.clone()))),
                expected,
                "{first} {recurrence:?}"
            );
        }
    }

    #[test]
    fn mair_1177_reads_the_paris_days_of_a_period() {
        // 00:30 in Paris (CEST) is still 22:30 the day before in UTC; 00:15 in winter time is 23:15.
        let window = |now: &str| {
            let (from, to) = mairie360_bffs_lib::dates::paris_date_window(30, at(now));
            calendar_query(&Period { from, to }).unwrap()
        };
        assert_eq!(
            window("2026-03-31T22:30:00Z"),
            (
                "2026-03-31T22:00:00Z".to_owned(),
                "2026-05-01T21:59:59Z".to_owned()
            )
        );
        assert_eq!(
            calendar_query(&paris_month(at("2026-03-31T22:30:00Z"))).unwrap(),
            (
                "2026-03-31T22:00:00Z".to_owned(),
                "2026-04-30T21:59:59Z".to_owned()
            )
        );
        assert_eq!(
            window("2026-12-31T23:15:00Z"),
            (
                "2026-12-31T23:00:00Z".to_owned(),
                "2027-01-31T22:59:59Z".to_owned()
            )
        );
        assert_eq!(
            calendar_query(&paris_month(at("2026-10-31T22:30:00Z"))).unwrap(),
            (
                "2026-09-30T22:00:00Z".to_owned(),
                "2026-10-31T22:59:59Z".to_owned()
            )
        );
        assert_eq!(
            calendar_query(&paris_month(at("2026-03-15T12:00:00Z"))).unwrap(),
            (
                "2026-02-28T23:00:00Z".to_owned(),
                "2026-03-31T21:59:59Z".to_owned()
            )
        );
    }
}
