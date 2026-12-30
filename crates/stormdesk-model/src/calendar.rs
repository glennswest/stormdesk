//! The panel's clock and its calendar (PANEL-003): days and months, and how a place writes the time.

/// A day of the Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    /// From 1.
    pub month: u32,
    pub day: u32,
}

pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// From Monday, as weekdays are counted here.
pub const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// How a place writes the time and begins its week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Regional {
    pub twelve_hours: bool,
    pub from_sunday: bool,
}

impl Regional {
    /// Those of a locale's name, as `en_US.UTF-8`; without a territory 24 hours, from Monday.
    pub fn of(locale: &str) -> Self {
        let name = locale.split(['.', '@']).next().unwrap_or_default();
        let territory = name.split_once('_').map_or("", |(_, t)| t);
        Self {
            twelve_hours: [
                "US", "CA", "AU", "NZ", "IN", "PK", "BD", "PH", "MY", "EG", "SA", "CO",
            ]
            .contains(&territory),
            from_sunday: [
                "US", "CA", "MX", "BR", "JP", "KR", "TW", "HK", "IN", "IL", "PH", "ZA", "CO", "PE",
                "VE", "SA",
            ]
            .contains(&territory),
        }
    }

    /// Those of the locale the time is written in, `var` being how the environment is read.
    pub fn of_environment(var: impl Fn(&str) -> Option<String>) -> Self {
        let locale = ["LC_ALL", "LC_TIME", "LANG"]
            .into_iter()
            .find_map(|name| var(name).filter(|v| !v.is_empty()));
        Self::of(&locale.unwrap_or_default())
    }
}

/// The time as the clock shows it.
pub fn time(hour: u32, minute: u32, twelve_hours: bool) -> String {
    if !twelve_hours {
        return format!("{hour:02}:{minute:02}");
    }
    let half = if hour < 12 { "AM" } else { "PM" };
    format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1)
}

fn is_leap(year: i32) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

fn days_in(year: i32, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The month `by` months after this one, or before it.
pub fn month_after(year: i32, month: u32, by: i32) -> (i32, u32) {
    let months = i64::from(year) * 12 + i64::from(month) - 1 + i64::from(by);
    let year = i32::try_from(months.div_euclid(12)).unwrap_or(year);
    (year, u32::try_from(months.rem_euclid(12)).unwrap_or(0) + 1)
}

impl Date {
    /// 0 is Monday.
    pub fn weekday(self) -> u32 {
        // Whole years before this one, of which 1 began on a Monday.
        let before = i64::from(self.year) - 1;
        let leaps = before.div_euclid(4) - before.div_euclid(100) + before.div_euclid(400);
        let this: u32 = (1..self.month).map(|m| days_in(self.year, m)).sum();
        let days = before * 365 + leaps + i64::from(this) + i64::from(self.day) - 1;
        u32::try_from(days.rem_euclid(7)).unwrap_or(0)
    }

    /// `Tuesday, 29 December 2026`.
    pub fn long(self) -> String {
        let name = |all: &[&'static str], i: u32| all.get(i as usize).copied().unwrap_or("");
        format!(
            "{}, {} {} {}",
            name(&WEEKDAYS, self.weekday()),
            self.day,
            name(&MONTHS, self.month.wrapping_sub(1)),
            self.year
        )
    }
}

/// The six weeks a month is shown in, with the days of the months beside it.
pub fn weeks(year: i32, month: u32, from_sunday: bool) -> Vec<Date> {
    let first = Date {
        year,
        month,
        day: 1,
    };
    let before = (first.weekday() + u32::from(from_sunday)) % 7;
    let (last_year, last_month) = month_after(year, month, -1);
    let (next_year, next_month) = month_after(year, month, 1);
    let (last, this) = (days_in(last_year, last_month), days_in(year, month));
    (0..42)
        .map(|i| {
            if i < before {
                Date {
                    year: last_year,
                    month: last_month,
                    day: last - before + i + 1,
                }
            } else if i - before < this {
                Date {
                    year,
                    month,
                    day: i - before + 1,
                }
            } else {
                Date {
                    year: next_year,
                    month: next_month,
                    day: i - before - this + 1,
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> Date {
        Date { year, month, day }
    }

    #[test]
    fn weekdays_are_right() {
        assert_eq!(date(2026, 12, 29).long(), "Tuesday, 29 December 2026");
        assert_eq!(date(1970, 1, 1).long(), "Thursday, 1 January 1970");
        assert_eq!(date(2000, 2, 29).long(), "Tuesday, 29 February 2000");
        assert_eq!(date(2100, 3, 1).long(), "Monday, 1 March 2100");
    }

    /// PANEL-003-b: the month's days are under their weekdays, whichever the week begins with.
    #[test]
    fn panel_003_b_a_month_in_weeks() {
        for (year, month) in [(2026, 12), (2024, 2), (2027, 2), (2026, 1)] {
            for from_sunday in [false, true] {
                let all = weeks(year, month, from_sunday);
                assert_eq!(all.len(), 42);
                assert!(all.is_sorted());
                let first = if from_sunday { 6 } else { 0 };
                assert!(all.iter().step_by(7).all(|d| d.weekday() == first));
                let of_it = all.iter().filter(|d| d.month == month).count();
                assert_eq!(of_it as u32, days_in(year, month));
                assert!(all[..7].contains(&date(year, month, 1)));
            }
        }
        // December 2026 begins on a Tuesday.
        assert_eq!(weeks(2026, 12, false)[0], date(2026, 11, 30));
        assert_eq!(weeks(2026, 12, true)[0], date(2026, 11, 29));
    }

    #[test]
    fn months_go_over_the_year() {
        assert_eq!(month_after(2026, 12, 1), (2027, 1));
        assert_eq!(month_after(2026, 1, -1), (2025, 12));
        assert_eq!(month_after(2026, 5, 12), (2027, 5));
    }

    #[test]
    fn the_time_as_the_place_writes_it() {
        assert_eq!(time(0, 5, true), "12:05 AM");
        assert_eq!(time(12, 0, true), "12:00 PM");
        assert_eq!(time(15, 7, true), "3:07 PM");
        assert_eq!(time(15, 7, false), "15:07");
        let us = Regional::of("en_US.UTF-8");
        assert!(us.twelve_hours && us.from_sunday);
        assert_eq!(Regional::of("de_DE@euro"), Regional::default());
        assert_eq!(Regional::of("C.UTF-8"), Regional::default());
        assert_eq!(Regional::of(""), Regional::default());
    }

    #[test]
    fn the_locale_of_the_time_comes_first() {
        let of = |set: &[(&str, &str)]| {
            Regional::of_environment(|name| {
                let found = set.iter().find(|(n, _)| *n == name);
                found.map(|(_, v)| (*v).to_owned())
            })
        };
        let us = Regional::of("en_US");
        assert_eq!(of(&[("LANG", "en_US.UTF-8")]), us);
        assert_eq!(of(&[("LANG", "de_DE.UTF-8"), ("LC_TIME", "en_US")]), us);
        assert_eq!(of(&[("LC_ALL", ""), ("LANG", "en_US")]), us);
        assert_eq!(of(&[]), Regional::default());
    }
}
