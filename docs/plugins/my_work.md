# My Work plugin

Table `my_work_duty` (migration `migrations/my_work/0001_duties.sql`): a recurring duty with a title, an assignee, a cadence (`daily`, `weekly` on a weekday 1 to 7 where 1 is Monday, or `monthly` on a day 1 to 31), a start date and an optional end date. A month shorter than the chosen day runs on its last day. The database rejects a cadence whose day columns disagree.

## `my_work.duty_save`

- Capability `my_work.duties`. The assignee, and for an edit the current assignee, must be inside the caller's scope: `own` is the caller only, `team` is people who share an active team, `all` is every active person.
- An unknown duty, or an assignee who is unknown, inactive or erased, is refused as not found; one outside the scope is denied. Both leave the database unchanged.
- Event `duty.changed`, with one audit entry from the runner.
- Creating tasks from a duty on schedule is a separate action (#142).

## Occurrence dates

- `occurrences::DutySchedule` and `occurrences::LocalDate` enumerate company-local `YYYY-MM-DD` dates inside the inclusive `[starts_on, min(through, ends_on)]` window using `Cadence::validate` and `backbone_core::dates::parse`.
- `monthly` days greater than a month's length clamp to that month's last day (including 29 February in leap years and 28 February in non-leap and non-400 century years).
- `DutySchedule::occurrences(after, through, limit)` returns up to `limit` dates (`1..=MAX_BATCH`) strictly after `after`, along with `next_after` and `has_more`, so catch-up resumes without duplicates or gaps. Worker authority, occurrence persistence and task creation stay in #142.
