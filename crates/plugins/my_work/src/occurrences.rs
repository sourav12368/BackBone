//! Company-local calendar date enumeration for recurring duties.
//!
//! Computes due dates inside a duty's inclusive `[starts_on, ends_on]` range
//! in bounded batches so catch-up across downtime resumes without skipping or
//! duplicating dates. Worker authority, persistence and task creation stay
//! separate (#142, decision 0033).

use crate::actions::Cadence;
use backbone_core::{actions::ActionError, dates};
use std::fmt;

/// Upper bound on one occurrence batch so catch-up stays bounded in memory and work.
pub const MAX_BATCH: usize = 1_000;

/// Validated company-local Gregorian date (`YYYY-MM-DD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDate {
    year: u16,
    month: u8,
    day: u8,
}

impl LocalDate {
    /// Parses `YYYY-MM-DD` using `backbone_core::dates::parse`.
    pub fn parse(text: &str) -> Result<Self, ActionError> {
        let (year, month, day) = dates::parse(text).ok_or(ActionError::Invalid)?;
        Ok(Self { year, month, day })
    }

    /// Validates `(year, month, day)` through `backbone_core::dates::parse`.
    pub fn from_ymd(year: u16, month: u8, day: u8) -> Result<Self, ActionError> {
        Self::parse(&format!("{year:04}-{month:02}-{day:02}"))
    }

    pub fn year(self) -> u16 {
        self.year
    }

    pub fn month(self) -> u8 {
        self.month
    }

    pub fn day(self) -> u8 {
        self.day
    }

    /// ISO weekday from `1` (Monday) to `7` (Sunday), matching `Cadence::Weekly`.
    pub fn weekday(self) -> u8 {
        ((self.days_since_epoch() + 3).rem_euclid(7) + 1) as u8
    }

    // Howard Hinnant's civil-from/to-days mapping, anchored at 1970-01-01 (day 0, Thursday).
    pub(crate) fn days_since_epoch(self) -> i64 {
        let y = i64::from(self.year) - if self.month <= 2 { 1 } else { 0 };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let m = i64::from(self.month);
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub(crate) fn from_days_since_epoch(days: i64) -> Option<Self> {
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
        Some(Self { year, month, day })
    }

    /// The previous calendar day, or `None` at the start of the calendar.
    pub(crate) fn day_before(self) -> Self {
        self.add_days(-1).unwrap_or(self)
    }

    fn add_days(self, offset: i64) -> Option<Self> {
        Self::from_days_since_epoch(self.days_since_epoch().checked_add(offset)?)
    }
}

impl fmt::Display for LocalDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Validated recurring duty schedule in company-local calendar dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DutySchedule {
    cadence: Cadence,
    starts_on: LocalDate,
    ends_on: Option<LocalDate>,
}

/// One bounded batch of due company-local dates and its resume cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceBatch {
    /// Due dates in strict ascending order, at most `limit`.
    pub dates: Vec<LocalDate>,
    /// Exclusive cursor to pass as `after` on the next batch.
    pub next_after: Option<LocalDate>,
    /// True when at least one more due date exists inside the inclusive range.
    pub has_more: bool,
}

impl DutySchedule {
    /// Validates the cadence and inclusive date range (`ends_on >= starts_on`).
    pub fn new(
        cadence: Cadence,
        starts_on: LocalDate,
        ends_on: Option<LocalDate>,
    ) -> Result<Self, ActionError> {
        cadence.validate()?;
        if let Some(end) = ends_on
            && end < starts_on
        {
            return Err(ActionError::Invalid);
        }
        Ok(Self {
            cadence,
            starts_on,
            ends_on,
        })
    }

    /// Parses `YYYY-MM-DD` strings via `backbone_core::dates::parse` and validates the schedule.
    pub fn parse(
        cadence: Cadence,
        starts_on: &str,
        ends_on: Option<&str>,
    ) -> Result<Self, ActionError> {
        let starts_on = LocalDate::parse(starts_on)?;
        let ends_on = ends_on.map(LocalDate::parse).transpose()?;
        Self::new(cadence, starts_on, ends_on)
    }

    pub fn cadence(&self) -> Cadence {
        self.cadence
    }

    pub fn starts_on(&self) -> LocalDate {
        self.starts_on
    }

    pub fn ends_on(&self) -> Option<LocalDate> {
        self.ends_on
    }

    /// Whether `date` is one of this schedule's due dates.
    pub fn includes(&self, date: LocalDate) -> Result<bool, ActionError> {
        let batch = self.occurrences(date.add_days(-1), date, 1)?;
        Ok(batch.dates == [date])
    }

    /// Enumerates up to `limit` company-local duty dates strictly after `after`
    /// and within `[starts_on, min(through, ends_on)]`.
    pub fn occurrences(
        &self,
        after: Option<LocalDate>,
        through: LocalDate,
        limit: usize,
    ) -> Result<OccurrenceBatch, ActionError> {
        if limit == 0 || limit > MAX_BATCH {
            return Err(ActionError::Invalid);
        }

        let upper_bound = match self.ends_on {
            Some(end) => through.min(end),
            None => through,
        };
        let lower_bound = match after {
            Some(cursor) => match cursor.add_days(1) {
                Some(next) => self.starts_on.max(next),
                None => {
                    return Ok(OccurrenceBatch {
                        dates: Vec::new(),
                        next_after: after,
                        has_more: false,
                    });
                }
            },
            None => self.starts_on,
        };

        if lower_bound > upper_bound {
            return Ok(OccurrenceBatch {
                dates: Vec::new(),
                next_after: after,
                has_more: false,
            });
        }

        let mut dates = Vec::with_capacity(limit.min(256));
        let mut current = first_on_or_after(self.cadence, lower_bound);
        let mut has_more = false;
        while let Some(date) = current {
            if date > upper_bound {
                break;
            }
            if dates.len() == limit {
                has_more = true;
                break;
            }
            dates.push(date);
            current = next_occurrence(self.cadence, date);
        }

        let next_after = dates.last().copied().or(after);
        Ok(OccurrenceBatch {
            dates,
            next_after,
            has_more,
        })
    }
}

pub(crate) fn days_in_month(year: u16, month: u8) -> u8 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => unreachable!("LocalDate month is validated to 1..=12"),
    }
}

fn clamped_month_date(year: u16, month: u8, target_day: u8) -> LocalDate {
    LocalDate {
        year,
        month,
        day: target_day.min(days_in_month(year, month)),
    }
}

fn next_month(year: u16, month: u8) -> Option<(u16, u8)> {
    if month == 12 {
        (year < 9999).then_some((year + 1, 1))
    } else {
        Some((year, month + 1))
    }
}

fn first_on_or_after(cadence: Cadence, lower_bound: LocalDate) -> Option<LocalDate> {
    match cadence {
        Cadence::Daily => Some(lower_bound),
        Cadence::Weekly { weekday } => {
            let delta = (i64::from(weekday) - i64::from(lower_bound.weekday())).rem_euclid(7);
            lower_bound.add_days(delta)
        }
        Cadence::Monthly { day } => {
            let candidate = clamped_month_date(lower_bound.year, lower_bound.month, day);
            if candidate >= lower_bound {
                Some(candidate)
            } else {
                let (year, month) = next_month(lower_bound.year, lower_bound.month)?;
                Some(clamped_month_date(year, month, day))
            }
        }
    }
}

fn next_occurrence(cadence: Cadence, current: LocalDate) -> Option<LocalDate> {
    match cadence {
        Cadence::Daily => current.add_days(1),
        Cadence::Weekly { .. } => current.add_days(7),
        Cadence::Monthly { day } => {
            let (year, month) = next_month(current.year, current.month)?;
            Some(clamped_month_date(year, month, day))
        }
    }
}

#[cfg(test)]
mod tests;
