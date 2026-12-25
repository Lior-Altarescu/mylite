use chrono::{Datelike, Duration, NaiveDate};

fn monday_first(mode: i64) -> bool {
    mode & 1 != 0
}

fn uses_week_year(mode: i64) -> bool {
    mode & 2 != 0
}

fn first_weekday(mode: i64) -> bool {
    // Sunday-first modes invert the first-weekday flag.
    (mode & 4 != 0) == monday_first(mode)
}

fn start_of_week(date: NaiveDate, monday: bool) -> NaiveDate {
    let weekday = if monday {
        date.weekday().num_days_from_monday()
    } else {
        date.weekday().num_days_from_sunday()
    };
    date - Duration::days(i64::from(weekday))
}

fn first_week_start(year: i32, mode: i64) -> NaiveDate {
    let monday = monday_first(mode);
    let jan1 = NaiveDate::from_ymd_opt(year, 1, 1).expect("valid calendar year");
    let mut start = start_of_week(jan1, monday);
    if first_weekday(mode) {
        if start < jan1 {
            start += Duration::days(7);
        }
    } else if (jan1 - start).num_days() >= 4 {
        start += Duration::days(7);
    }
    start
}

pub(super) fn number(date: NaiveDate, mode: i64, year_week: bool) -> i64 {
    let mode = (mode & 7) | if year_week { 2 } else { 0 };
    let calendar_year = date.year();
    let this_start = first_week_start(calendar_year, mode);
    let (week_year, start) = if uses_week_year(mode) && date < this_start {
        let year = calendar_year - 1;
        (year, first_week_start(year, mode))
    } else {
        let next_start = first_week_start(calendar_year + 1, mode);
        if uses_week_year(mode) && date >= next_start {
            (calendar_year + 1, next_start)
        } else {
            (calendar_year, this_start)
        }
    };
    let week = if !uses_week_year(mode) && date < start {
        0
    } else {
        (date - start).num_days() / 7 + 1
    };
    if year_week {
        i64::from(week_year) * 100 + week
    } else {
        week
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn all_week_modes_match_start_day_and_first_week_rules() {
        let jan1 = date(2021, 1, 1); // Friday
        let expected = [0, 0, 52, 53, 0, 0, 53, 52];
        for (mode, week) in expected.into_iter().enumerate() {
            assert_eq!(number(jan1, mode as i64, false), week, "mode {mode}");
        }
        let sunday = date(2021, 1, 3);
        assert_eq!(number(sunday, 0, false), 1);
        assert_eq!(number(sunday, 1, false), 0);
        assert_eq!(number(sunday, 2, false), 1);
        assert_eq!(number(sunday, 3, false), 53);
        assert_eq!(number(sunday, 4, false), 1);
        assert_eq!(number(sunday, 5, false), 0);
        assert_eq!(number(sunday, 6, false), 1);
        assert_eq!(number(sunday, 7, false), 52);
    }

    #[test]
    fn yearweek_uses_week_year_across_calendar_boundaries() {
        let dec31 = date(2021, 12, 31);
        let jan1 = date(2022, 1, 1);
        assert_eq!(number(dec31, 0, true), 202152);
        assert_eq!(number(jan1, 0, true), 202152);
        assert_eq!(number(dec31, 3, true), 202152);
        assert_eq!(number(jan1, 3, true), 202152);
        assert_eq!(number(date(2022, 1, 3), 3, true), 202201);
    }

    #[test]
    fn non_year_week_modes_can_report_week_zero() {
        assert_eq!(number(date(2021, 1, 1), 0, false), 0);
        assert_eq!(number(date(2021, 1, 1), 1, false), 0);
        assert_eq!(number(date(2021, 1, 1), 2, false), 52);
        assert_eq!(number(date(2021, 1, 1), 3, false), 53);
    }
}
