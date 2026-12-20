use super::*;

fn d(text: &str) -> LocalDate {
    LocalDate::parse(text).unwrap()
}

fn texts(batch: &OccurrenceBatch) -> Vec<String> {
    batch.dates.iter().map(ToString::to_string).collect()
}

fn collect_all_in_batches(
    schedule: &DutySchedule,
    through: LocalDate,
    limit: usize,
) -> Vec<LocalDate> {
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let batch = schedule.occurrences(after, through, limit).unwrap();
        for date in &batch.dates {
            if let Some(prev) = all.last() {
                assert!(date > prev, "duplicate or unsorted date: {date}");
            }
        }
        all.extend(batch.dates);
        after = batch.next_after;
        if !batch.has_more {
            let empty = schedule.occurrences(after, through, limit).unwrap();
            assert!(empty.dates.is_empty());
            assert!(!empty.has_more);
            assert_eq!(empty.next_after, after);
            break;
        }
    }
    all
}

#[test]
fn local_date_validates_formats_and_computes_iso_weekdays() {
    assert_eq!(d("1970-01-01").weekday(), 4);
    assert_eq!(d("2000-02-29").weekday(), 2);
    assert_eq!(d("2024-02-29").weekday(), 4);
    assert_eq!(d("2027-01-04").weekday(), 1);
    assert_eq!(d("2027-01-10").weekday(), 7);
    assert_eq!(d("2100-02-28").weekday(), 7);

    let ymd = LocalDate::from_ymd(2024, 2, 29).unwrap();
    assert_eq!((ymd.year(), ymd.month(), ymd.day()), (2024, 2, 29));
    assert_eq!(ymd.to_string(), "2024-02-29");
}

#[test]
fn daily_schedule_crosses_month_leap_and_year_boundaries_inclusively() {
    let schedule = DutySchedule::parse(Cadence::Daily, "2024-02-28", Some("2024-03-02")).unwrap();
    let batch = schedule.occurrences(None, d("2024-03-10"), 10).unwrap();
    assert_eq!(
        texts(&batch),
        ["2024-02-28", "2024-02-29", "2024-03-01", "2024-03-02"]
    );
    assert_eq!(batch.next_after, Some(d("2024-03-02")));
    assert!(!batch.has_more);

    let year_end = DutySchedule::parse(Cadence::Daily, "2027-12-30", None).unwrap();
    let batch = year_end.occurrences(None, d("2028-01-02"), 10).unwrap();
    assert_eq!(
        texts(&batch),
        ["2027-12-30", "2027-12-31", "2028-01-01", "2028-01-02"]
    );
}

#[test]
fn weekly_schedule_aligns_to_target_weekday_inside_inclusive_bounds() {
    // 2027-01-04 is Monday (1); target Friday (5) starts on 2027-01-08.
    let friday = DutySchedule::parse(
        Cadence::Weekly { weekday: 5 },
        "2027-01-04",
        Some("2027-01-22"),
    )
    .unwrap();
    let batch = friday.occurrences(None, d("2027-01-29"), 10).unwrap();
    assert_eq!(texts(&batch), ["2027-01-08", "2027-01-15", "2027-01-22"]);
    assert!(!batch.has_more);

    // Starting on the matching weekday includes starts_on; 2024-02-29 is Thursday (4).
    let thursday = DutySchedule::parse(Cadence::Weekly { weekday: 4 }, "2024-02-22", None).unwrap();
    let batch = thursday.occurrences(None, d("2024-03-07"), 10).unwrap();
    assert_eq!(texts(&batch), ["2024-02-22", "2024-02-29", "2024-03-07"]);

    // Sunday (7) crossing year end: 2027-12-26 is Sunday.
    let sunday = DutySchedule::parse(Cadence::Weekly { weekday: 7 }, "2027-12-20", None).unwrap();
    let batch = sunday.occurrences(None, d("2028-01-02"), 10).unwrap();
    assert_eq!(texts(&batch), ["2027-12-26", "2028-01-02"]);
}

#[test]
fn monthly_schedule_clamps_short_months_and_follows_leap_year_rules() {
    let end_of_month =
        DutySchedule::parse(Cadence::Monthly { day: 31 }, "2024-01-31", None).unwrap();
    let leap_year = end_of_month.occurrences(None, d("2024-05-31"), 10).unwrap();
    assert_eq!(
        texts(&leap_year),
        [
            "2024-01-31",
            "2024-02-29",
            "2024-03-31",
            "2024-04-30",
            "2024-05-31",
        ]
    );

    let non_leap = DutySchedule::parse(Cadence::Monthly { day: 29 }, "2025-01-29", None).unwrap();
    let batch = non_leap.occurrences(None, d("2025-03-29"), 10).unwrap();
    assert_eq!(texts(&batch), ["2025-01-29", "2025-02-28", "2025-03-29"]);

    // Century rules: 2000 is a leap year (400-year rule), 2100 is not (100-year rule).
    let y2000 = DutySchedule::parse(Cadence::Monthly { day: 29 }, "2000-02-01", None).unwrap();
    assert_eq!(
        texts(&y2000.occurrences(None, d("2000-02-29"), 5).unwrap()),
        ["2000-02-29"]
    );
    let y2100 = DutySchedule::parse(Cadence::Monthly { day: 31 }, "2100-02-01", None).unwrap();
    assert_eq!(
        texts(&y2100.occurrences(None, d("2100-02-28"), 5).unwrap()),
        ["2100-02-28"]
    );

    // Clamped date before starts_on skips that month; clamped date on/after starts_on runs.
    let skips_feb = DutySchedule::parse(Cadence::Monthly { day: 28 }, "2024-02-29", None).unwrap();
    assert_eq!(
        texts(&skips_feb.occurrences(None, d("2024-03-31"), 5).unwrap()),
        ["2024-03-28"]
    );
    let runs_feb = DutySchedule::parse(Cadence::Monthly { day: 31 }, "2024-02-28", None).unwrap();
    assert_eq!(
        texts(&runs_feb.occurrences(None, d("2024-03-31"), 5).unwrap()),
        ["2024-02-29", "2024-03-31"]
    );
}

#[test]
fn inclusive_bounds_and_end_dates_are_respected() {
    // Single-day inclusive range matching cadence.
    let single = DutySchedule::parse(
        Cadence::Monthly { day: 31 },
        "2024-01-31",
        Some("2024-01-31"),
    )
    .unwrap();
    let batch = single.occurrences(None, d("2024-01-31"), 5).unwrap();
    assert_eq!(texts(&batch), ["2024-01-31"]);
    assert!(!batch.has_more);

    // Single-day inclusive range not matching cadence.
    let miss = DutySchedule::parse(
        Cadence::Weekly { weekday: 1 },
        "2027-01-05",
        Some("2027-01-05"),
    )
    .unwrap();
    let batch = miss.occurrences(None, d("2027-01-10"), 5).unwrap();
    assert!(batch.dates.is_empty());
    assert_eq!(batch.next_after, None);
    assert!(!batch.has_more);

    // Before starts_on yields empty batch without error.
    let future = DutySchedule::parse(Cadence::Daily, "2027-02-01", None).unwrap();
    let batch = future.occurrences(None, d("2027-01-31"), 5).unwrap();
    assert!(batch.dates.is_empty());
    assert!(!batch.has_more);

    // Clamped 2024-02-29 falls after ends_on = 2024-02-28 so February is excluded.
    let ended = DutySchedule::parse(
        Cadence::Monthly { day: 31 },
        "2024-01-31",
        Some("2024-02-28"),
    )
    .unwrap();
    let batch = ended.occurrences(None, d("2024-04-30"), 5).unwrap();
    assert_eq!(texts(&batch), ["2024-01-31"]);
    assert!(!batch.has_more);
}

#[test]
fn bounded_resume_matches_full_enumeration_without_duplicates_or_gaps() {
    let daily = DutySchedule::parse(Cadence::Daily, "2024-02-25", Some("2024-03-10")).unwrap();
    let expected = daily.occurrences(None, d("2024-03-15"), 100).unwrap().dates;
    assert_eq!(expected.len(), 15);
    assert_eq!(collect_all_in_batches(&daily, d("2024-03-15"), 4), expected);

    let weekly = DutySchedule::parse(Cadence::Weekly { weekday: 3 }, "2026-12-01", None).unwrap();
    let expected_weekly = weekly
        .occurrences(None, d("2027-03-01"), 100)
        .unwrap()
        .dates;
    assert_eq!(
        collect_all_in_batches(&weekly, d("2027-03-01"), 3),
        expected_weekly
    );

    let monthly = DutySchedule::parse(Cadence::Monthly { day: 30 }, "2023-11-30", None).unwrap();
    let expected_monthly = monthly
        .occurrences(None, d("2025-04-30"), 100)
        .unwrap()
        .dates;
    assert_eq!(
        collect_all_in_batches(&monthly, d("2025-04-30"), 5),
        expected_monthly
    );
}

#[test]
fn batch_boundary_sets_has_more_only_when_another_date_is_due() {
    let daily = DutySchedule::parse(Cadence::Daily, "2027-01-01", Some("2027-01-04")).unwrap();

    // Exactly limit dates remain: has_more must be false.
    let exact = daily.occurrences(None, d("2027-01-04"), 4).unwrap();
    assert_eq!(exact.dates.len(), 4);
    assert_eq!(exact.next_after, Some(d("2027-01-04")));
    assert!(!exact.has_more);

    // One more due date exists: has_more must be true and resume finishes cleanly.
    let first = daily.occurrences(None, d("2027-01-04"), 3).unwrap();
    assert_eq!(texts(&first), ["2027-01-01", "2027-01-02", "2027-01-03"]);
    assert!(first.has_more);

    let second = daily
        .occurrences(first.next_after, d("2027-01-04"), 3)
        .unwrap();
    assert_eq!(texts(&second), ["2027-01-04"]);
    assert!(!second.has_more);
}

#[test]
fn cursor_boundaries_handle_clock_skew_prestart_and_year_9999() {
    let schedule = DutySchedule::parse(Cadence::Daily, "2027-01-10", None).unwrap();

    // Cursor before starts_on still starts at starts_on.
    let b1 = schedule
        .occurrences(Some(d("2027-01-05")), d("2027-01-11"), 5)
        .unwrap();
    assert_eq!(texts(&b1), ["2027-01-10", "2027-01-11"]);

    // Cursor ahead of through (e.g. clock adjustment) preserves cursor and emits nothing.
    let b2 = schedule
        .occurrences(Some(d("2027-01-12")), d("2027-01-11"), 5)
        .unwrap();
    assert!(b2.dates.is_empty());
    assert_eq!(b2.next_after, Some(d("2027-01-12")));
    assert!(!b2.has_more);

    // Max supported date 9999-12-31 across all cadences without overflow.
    let max_daily = DutySchedule::parse(Cadence::Daily, "9999-12-30", None).unwrap();
    let end = max_daily.occurrences(None, d("9999-12-31"), 5).unwrap();
    assert_eq!(texts(&end), ["9999-12-30", "9999-12-31"]);
    assert!(!end.has_more);

    let after_max = max_daily
        .occurrences(Some(d("9999-12-31")), d("9999-12-31"), 5)
        .unwrap();
    assert!(after_max.dates.is_empty());
    assert!(!after_max.has_more);

    let max_monthly =
        DutySchedule::parse(Cadence::Monthly { day: 31 }, "9999-12-01", None).unwrap();
    let end_m = max_monthly.occurrences(None, d("9999-12-31"), 5).unwrap();
    assert_eq!(texts(&end_m), ["9999-12-31"]);
    assert!(!end_m.has_more);

    let max_weekly =
        DutySchedule::parse(Cadence::Weekly { weekday: 5 }, "9999-12-27", None).unwrap();
    let end_w = max_weekly.occurrences(None, d("9999-12-31"), 5).unwrap();
    assert_eq!(texts(&end_w), ["9999-12-31"]);
    assert!(!end_w.has_more);
}

#[test]
fn invalid_cadences_dates_ranges_and_batch_limits_are_refused() {
    for bad_cadence in [
        Cadence::Weekly { weekday: 0 },
        Cadence::Weekly { weekday: 8 },
        Cadence::Monthly { day: 0 },
        Cadence::Monthly { day: 32 },
    ] {
        assert_eq!(
            DutySchedule::parse(bad_cadence, "2027-01-04", None),
            Err(ActionError::Invalid),
            "{bad_cadence:?}"
        );
    }

    for bad_date in [
        "2027-02-29",
        "2100-02-29",
        "2027-04-31",
        "2027-13-01",
        "0000-01-01",
        "2027-1-04",
        "2027-01-04 ",
        "",
    ] {
        assert_eq!(
            LocalDate::parse(bad_date),
            Err(ActionError::Invalid),
            "{bad_date:?}"
        );
        assert_eq!(
            DutySchedule::parse(Cadence::Daily, bad_date, None),
            Err(ActionError::Invalid),
            "{bad_date:?}"
        );
        assert_eq!(
            DutySchedule::parse(Cadence::Daily, "2027-01-04", Some(bad_date)),
            Err(ActionError::Invalid),
            "{bad_date:?}"
        );
    }

    for (y, m, day) in [(2027, 2, 29), (2100, 2, 29), (0, 1, 1), (10_000, 1, 1)] {
        assert_eq!(LocalDate::from_ymd(y, m, day), Err(ActionError::Invalid));
    }

    assert_eq!(
        DutySchedule::parse(Cadence::Daily, "2027-01-10", Some("2027-01-09")),
        Err(ActionError::Invalid)
    );

    let valid = DutySchedule::parse(Cadence::Daily, "2027-01-04", None).unwrap();
    assert_eq!(
        valid.occurrences(None, d("2027-01-10"), 0),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        valid.occurrences(None, d("2027-01-10"), MAX_BATCH + 1),
        Err(ActionError::Invalid)
    );
}
