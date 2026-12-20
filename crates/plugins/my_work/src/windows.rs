//! Shared company-local due-date classification and overdue-first ordering.
//!
//! Both personal (`my_work.list`) and team (`my_work.team_list`) views classify
//! work items against the same company-local `today` and `week_start` and order
//! overdue items before all other items without deciding view-level policies.

use crate::occurrences::LocalDate;
use backbone_core::actions::ActionError;
use std::cmp::Ordering;

/// Mutually exclusive due-date bucket for a work item relative to a company-local date.
///
/// Variant order defines the overdue-first ranking: `Overdue` sorts before `Today`,
/// followed by `ThisWeek`, `ThisMonth`, `Later`, `NoDate`, and finally `Completed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DueWindow {
    Overdue,
    Today,
    ThisWeek,
    ThisMonth,
    Later,
    NoDate,
    Completed,
}

impl DueWindow {
    /// Returns `true` only when the item is open and due before `today`.
    pub fn is_overdue(self) -> bool {
        self == Self::Overdue
    }
}

/// Company-local calendar windows anchored at `today` and `week_start` (`1` = Monday .. `7` = Sunday).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateWindows {
    today: LocalDate,
    week_start: u8,
    today_days: i64,
    week_start_days: i64,
    week_end_days: i64,
    month_start: LocalDate,
    month_end: LocalDate,
}

/// Sort key for one work item: optional due date, completion flag, and deterministic tie-breaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueKey<T> {
    pub due_on: Option<LocalDate>,
    pub completed: bool,
    pub tie: T,
}

impl DateWindows {
    /// Builds calendar windows for a company-local `today` and ISO `week_start` (`1..=7`).
    pub fn new(today: LocalDate, week_start: u8) -> Result<Self, ActionError> {
        if !(1..=7).contains(&week_start) {
            return Err(ActionError::Invalid);
        }
        let today_days = days_since_epoch(today);
        let offset = (i64::from(today.weekday()) - i64::from(week_start)).rem_euclid(7);
        let week_start_days = today_days - offset;
        let week_end_days = week_start_days + 6;
        let month_start = LocalDate::from_ymd(today.year(), today.month(), 1)?;
        let month_end = LocalDate::from_ymd(
            today.year(),
            today.month(),
            days_in_month(today.year(), today.month()),
        )?;

        Ok(Self {
            today,
            week_start,
            today_days,
            week_start_days,
            week_end_days,
            month_start,
            month_end,
        })
    }

    /// Parses `today` (`YYYY-MM-DD`) via `backbone_core::dates::parse` and validates `week_start`.
    pub fn parse(today: &str, week_start: u8) -> Result<Self, ActionError> {
        Self::new(LocalDate::parse(today)?, week_start)
    }

    pub fn today(self) -> LocalDate {
        self.today
    }

    pub fn week_start(self) -> u8 {
        self.week_start
    }

    /// Inclusive start of the 7-day company week containing `today`, or `None` before `0001-01-01`.
    pub fn week_starts_on(self) -> Option<LocalDate> {
        from_days_since_epoch(self.week_start_days)
    }

    /// Inclusive end of the 7-day company week containing `today`, or `None` after `9999-12-31`.
    pub fn week_ends_on(self) -> Option<LocalDate> {
        from_days_since_epoch(self.week_end_days)
    }

    pub fn month_starts_on(self) -> LocalDate {
        self.month_start
    }

    pub fn month_ends_on(self) -> LocalDate {
        self.month_end
    }

    /// Returns `true` if `date` falls inside the 7-day company week containing `today`.
    pub fn in_calendar_week(self, date: LocalDate) -> bool {
        (self.week_start_days..=self.week_end_days).contains(&days_since_epoch(date))
    }

    /// Returns `true` if `date` falls in the same calendar year and month as `today`.
    pub fn in_calendar_month(self, date: LocalDate) -> bool {
        date.year() == self.today.year() && date.month() == self.today.month()
    }

    /// Classifies an item from its optional company-local due date and completion state.
    pub fn classify(self, due_on: Option<LocalDate>, completed: bool) -> DueWindow {
        if completed {
            return DueWindow::Completed;
        }
        let Some(due) = due_on else {
            return DueWindow::NoDate;
        };
        let due_days = days_since_epoch(due);
        if due_days < self.today_days {
            DueWindow::Overdue
        } else if due_days == self.today_days {
            DueWindow::Today
        } else if due_days <= self.week_end_days {
            DueWindow::ThisWeek
        } else if self.in_calendar_month(due) {
            DueWindow::ThisMonth
        } else {
            DueWindow::Later
        }
    }

    /// Parses an optional `YYYY-MM-DD` due date and classifies it against `today`.
    pub fn classify_str(
        self,
        due_on: Option<&str>,
        completed: bool,
    ) -> Result<DueWindow, ActionError> {
        let parsed = due_on.map(LocalDate::parse).transpose()?;
        Ok(self.classify(parsed, completed))
    }

    /// Compares two items deterministically: overdue first, then earliest due date,
    /// open undated items, completed items (dated before undated), and finally `tie`.
    pub fn compare<T: Ord>(self, a: &DueKey<T>, b: &DueKey<T>) -> Ordering {
        self.classify(a.due_on, a.completed)
            .cmp(&self.classify(b.due_on, b.completed))
            .then_with(|| compare_optional_dates(a.due_on, b.due_on))
            .then_with(|| a.tie.cmp(&b.tie))
    }
}

fn compare_optional_dates(a: Option<LocalDate>, b: Option<LocalDate>) -> Ordering {
    match (a, b) {
        (Some(da), Some(db)) => da.cmp(&db),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn days_in_month(year: u16, month: u8) -> u8 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => unreachable!("LocalDate month is validated to 1..=12"),
    }
}

// Howard Hinnant's civil-from/to-days mapping anchored at 1970-01-01 (day 0).
fn days_since_epoch(date: LocalDate) -> i64 {
    let y = i64::from(date.year()) - if date.month() <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(date.month());
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(date.day()) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn from_days_since_epoch(days: i64) -> Option<LocalDate> {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = (mp + if mp < 10 { 3 } else { -9 }) as u8;
    let year = u16::try_from(y + if month <= 2 { 1 } else { 0 })
        .ok()
        .filter(|&y| (1..=9999).contains(&y))?;
    LocalDate::from_ymd(year, month, day).ok()
}

#[cfg(test)]
mod tests;
