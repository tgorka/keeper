//! Which days are asked for, what they are called, and where one can go from
//! them. Every step a window offers is computed here.

use chrono::{Datelike, Days, Months, NaiveDate, Weekday};
use keeper_calendar_api::{
    CalendarDaysInput, CalendarRangeVm, CalendarSpan, CalendarWaysVm, MAX_DAYS,
};
use keeper_runtime_api::OpError;

/// The years a date may be in: beyond them no calendar has a day, and every step
/// from one of them is still a date.
const YEARS: std::ops::RangeInclusive<i32> = 1900..=2999;
/// How far the date of one moment can be apart in two places of the earth.
const APART: Days = Days::new(2);

/// The first day and the last, itself among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    pub(crate) from: NaiveDate,
    pub(crate) to: NaiveDate,
}

pub(crate) fn date(field: &'static str, text: &str) -> Result<NaiveDate, OpError> {
    // As long as `2026-12-21` and no other spelling of it.
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .filter(|date| text.len() == 10 && YEARS.contains(&date.year()))
        .ok_or_else(|| OpError::invalid_argument(field, "a date, as 2026-12-21"))
}

impl Range {
    /// The days `input` asks for, `today` being this device's.
    pub(crate) fn asked(input: &CalendarDaysInput, today: NaiveDate) -> Result<Self, OpError> {
        let from = match (&input.from, &input.to) {
            (None, None) => return Ok(Self::of(input.span.unwrap_or_default(), today)),
            (None, Some(_)) => {
                return Err(OpError::invalid_argument("/from", "say the first day too"))
            }
            (Some(from), _) => date("/from", from)?,
        };
        let to = match &input.to {
            Some(to) => date("/to", to)?,
            None => from,
        };
        if to < from {
            return Err(OpError::invalid_argument(
                "/to",
                "it is before the first day",
            ));
        }
        let asked = Self { from, to };
        if asked.count() > u64::from(MAX_DAYS) {
            return Err(OpError::invalid_argument(
                "/to",
                format!("at most {MAX_DAYS} days are answered at once"),
            ));
        }
        Ok(asked)
    }

    /// The `span` that `day` is in.
    pub(crate) fn of(span: CalendarSpan, day: NaiveDate) -> Self {
        match span {
            CalendarSpan::Day => Self { from: day, to: day },
            CalendarSpan::Week => {
                let week = day.week(Weekday::Mon);
                Self {
                    from: week.first_day(),
                    to: week.last_day(),
                }
            }
            CalendarSpan::Month => {
                let from = day - Days::new(u64::from(day.day0()));
                Self {
                    from,
                    to: from + Months::new(1) - Days::new(1),
                }
            }
        }
    }

    pub(crate) fn span(self) -> Option<CalendarSpan> {
        [CalendarSpan::Day, CalendarSpan::Week, CalendarSpan::Month]
            .into_iter()
            .find(|span| Self::of(*span, self.from) == self)
    }

    fn count(self) -> u64 {
        u64::try_from((self.to - self.from).num_days()).unwrap_or(0) + 1
    }

    pub(crate) fn has(self, day: NaiveDate) -> bool {
        (self.from..=self.to).contains(&day)
    }

    pub(crate) fn days(self) -> impl Iterator<Item = NaiveDate> {
        self.from.iter_days().take_while(move |day| *day <= self.to)
    }

    /// The months whose documents may hold an event of these days, as `2026-12`,
    /// in order. A document's month is one of the calendar's own time zone: at the
    /// end of a month the next one's can hold what is still this month here, and at
    /// its beginning the last one's what is this month here already.
    pub(crate) fn months(self) -> Vec<String> {
        let last = self.to + APART;
        let mut month = Self::of(CalendarSpan::Month, self.from - APART);
        let mut months = Vec::new();
        while month.from <= last {
            months.push(month.from.format("%Y-%m").to_string());
            month = month.later();
        }
        months
    }

    fn later(self) -> Self {
        if self.span() == Some(CalendarSpan::Month) {
            return Self::of(CalendarSpan::Month, self.to + Days::new(1));
        }
        let days = Days::new(self.count());
        Self {
            from: self.from + days,
            to: self.to + days,
        }
    }

    fn earlier(self) -> Self {
        if self.span() == Some(CalendarSpan::Month) {
            return Self::of(CalendarSpan::Month, self.from - Days::new(1));
        }
        let days = Days::new(self.count());
        Self {
            from: self.from - days,
            to: self.to - days,
        }
    }

    pub(crate) fn ways(self, today: NaiveDate) -> CalendarWaysVm {
        let on = if self.has(today) { today } else { self.from };
        let around = |span| Self::of(span, on).vm();
        CalendarWaysVm {
            earlier: self.earlier().vm(),
            later: self.later().vm(),
            today: match self.span() {
                Some(span) => Self::of(span, today),
                None => Self {
                    from: today,
                    to: today + Days::new(self.count() - 1),
                },
            }
            .vm(),
            day: around(CalendarSpan::Day),
            week: around(CalendarSpan::Week),
            month: around(CalendarSpan::Month),
        }
    }

    pub(crate) fn vm(self) -> CalendarRangeVm {
        CalendarRangeVm {
            from: self.from.to_string(),
            to: self.to.to_string(),
        }
    }

    /// These days in words.
    pub(crate) fn title(self) -> String {
        let Self { from, to } = self;
        let words = |day: NaiveDate, how: &str| day.format(how).to_string();
        let whole = "%-d %B %Y";
        if from == to {
            return words(from, "%A %-d %B %Y");
        }
        if self.span() == Some(CalendarSpan::Month) {
            return words(from, "%B %Y");
        }
        let short = if from.year() != to.year() {
            whole
        } else if from.month() != to.month() {
            "%-d %B"
        } else {
            "%-d"
        };
        format!("{} to {}", words(from, short), words(to, whole))
    }
}

/// `Wednesday 23 December`.
pub(crate) fn name(day: NaiveDate) -> String {
    day.format("%A %-d %B").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_calendar_api::CalendarTarget;

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("a date")
    }

    fn range(from: &str, to: &str) -> Range {
        Range {
            from: day(from),
            to: day(to),
        }
    }

    fn input(
        from: Option<&str>,
        to: Option<&str>,
        span: Option<CalendarSpan>,
    ) -> CalendarDaysInput {
        CalendarDaysInput {
            target: CalendarTarget {
                server: "https://hq.example".to_owned(),
                domain: "alpha".to_owned(),
            },
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
            span,
        }
    }

    #[test]
    fn a_span_is_the_one_today_is_in() {
        let today = day("2026-12-23");
        let asked = |span| Range::asked(&input(None, None, span), today).expect("a range");
        assert_eq!(asked(None), range("2026-12-21", "2026-12-27"));
        assert_eq!(
            asked(Some(CalendarSpan::Day)),
            range("2026-12-23", "2026-12-23")
        );
        assert_eq!(
            asked(Some(CalendarSpan::Month)),
            range("2026-12-01", "2026-12-31")
        );
        // A Monday and a Sunday are the ends of their own week, and February ends early.
        let week = |of| Range::of(CalendarSpan::Week, day(of));
        assert_eq!(week("2026-12-21"), week("2026-12-27"));
        assert_eq!(
            Range::of(CalendarSpan::Month, day("2027-02-28")),
            range("2027-02-01", "2027-02-28")
        );
    }

    #[test]
    fn what_is_no_range_is_refused_by_its_field() {
        let today = day("2026-12-23");
        for (from, to, field) in [
            (Some("2026-13-01"), None, "/from"),
            (Some("today"), None, "/from"),
            (Some("2026-1-1"), None, "/from"),
            (Some("9999-12-31"), None, "/from"),
            (None, Some("2026-12-23"), "/from"),
            (Some("2026-12-23"), Some("2026-12-22"), "/to"),
            (Some("2026-12-01"), Some("2027-02-01"), "/to"),
            (Some("2026-12-01"), Some("tomorrow"), "/to"),
        ] {
            let refused = Range::asked(&input(from, to, None), today).expect_err("refused");
            assert_eq!(refused.reason, field, "{from:?} {to:?}");
        }
        let most = input(Some("2026-12-01"), Some("2027-01-31"), None);
        assert!(Range::asked(&most, today).is_ok());
    }

    #[test]
    fn each_step_keeps_the_span() {
        let today = day("2026-12-23");
        let vm = |from: &str, to: &str| range(from, to).vm();
        let week = range("2026-12-28", "2027-01-03").ways(today);
        assert_eq!(week.earlier, vm("2026-12-21", "2026-12-27"));
        assert_eq!(week.later, vm("2027-01-04", "2027-01-10"));
        assert_eq!(week.today, vm("2026-12-21", "2026-12-27"));
        // Today is not among them: the first day speaks for them.
        assert_eq!(week.day, vm("2026-12-28", "2026-12-28"));
        assert_eq!(week.month, vm("2026-12-01", "2026-12-31"));

        let month = range("2026-12-01", "2026-12-31").ways(today);
        assert_eq!(month.earlier, vm("2026-11-01", "2026-11-30"));
        assert_eq!(month.later, vm("2027-01-01", "2027-01-31"));
        assert_eq!(month.day, vm("2026-12-23", "2026-12-23"));
        assert_eq!(month.week, vm("2026-12-21", "2026-12-27"));

        let three = range("2026-12-01", "2026-12-03").ways(today);
        assert_eq!(three.later, vm("2026-12-04", "2026-12-06"));
        assert_eq!(three.today, vm("2026-12-23", "2026-12-25"));
    }

    #[test]
    fn the_months_beside_an_end_are_read_too() {
        assert_eq!(range("2026-12-21", "2026-12-27").months(), ["2026-12"]);
        assert_eq!(
            range("2026-12-01", "2026-12-31").months(),
            ["2026-11", "2026-12", "2027-01"]
        );
        assert_eq!(
            range("2026-12-30", "2026-12-30").months(),
            ["2026-12", "2027-01"]
        );
    }

    #[test]
    fn days_are_called_as_a_person_says_them() {
        for (from, to, title) in [
            ("2026-12-23", "2026-12-23", "Wednesday 23 December 2026"),
            ("2026-12-21", "2026-12-27", "21 to 27 December 2026"),
            ("2026-11-30", "2026-12-06", "30 November to 6 December 2026"),
            (
                "2026-12-28",
                "2027-01-03",
                "28 December 2026 to 3 January 2027",
            ),
            ("2026-12-01", "2026-12-31", "December 2026"),
        ] {
            assert_eq!(range(from, to).title(), title);
        }
        assert_eq!(name(day("2026-12-03")), "Thursday 3 December");
    }
}
