use super::*;

fn d(text: &str) -> LocalDate {
    LocalDate::parse(text).unwrap()
}

#[test]
fn validates_today_and_week_start_and_refuses_invalid_inputs() {
    for week_start in 1..=7 {
        let windows = DateWindows::parse("2026-12-21", week_start).unwrap();
        assert_eq!(windows.today(), d("2026-12-21"));
        assert_eq!(windows.week_start(), week_start);
    }

    for bad_week_start in [0, 8, u8::MAX] {
        assert_eq!(
            DateWindows::new(d("2026-12-21"), bad_week_start),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            DateWindows::parse("2026-12-21", bad_week_start),
            Err(ActionError::Invalid)
        );
    }

    for bad_date in [
        "2027-02-29",
        "2100-02-29",
        "2026-04-31",
        "2026-13-01",
        "0000-01-01",
        "2026-12-1",
        "2026-12-21 ",
        "",
    ] {
        assert_eq!(
            DateWindows::parse(bad_date, 1),
            Err(ActionError::Invalid),
            "{bad_date:?}"
        );
    }

    let valid = DateWindows::parse("2026-12-21", 1).unwrap();
    assert_eq!(
        valid.classify_str(Some("2027-02-29"), false),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        valid.classify_str(Some("2026-12-20"), false),
        Ok(DueWindow::Overdue)
    );
    assert_eq!(valid.classify_str(None, false), Ok(DueWindow::NoDate));
}

#[test]
fn classifies_week_boundaries_across_company_week_starts() {
    // 2026-12-21 is Monday; with Monday start (1), week is 2026-12-21..=2026-12-27.
    let mon_start = DateWindows::parse("2026-12-21", 1).unwrap();
    assert_eq!(mon_start.week_starts_on(), Some(d("2026-12-21")));
    assert_eq!(mon_start.week_ends_on(), Some(d("2026-12-27")));
    assert_eq!(
        mon_start.classify(Some(d("2026-12-20")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        mon_start.classify(Some(d("2026-12-21")), false),
        DueWindow::Today
    );
    assert_eq!(
        mon_start.classify(Some(d("2026-12-22")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        mon_start.classify(Some(d("2026-12-27")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        mon_start.classify(Some(d("2026-12-28")), false),
        DueWindow::ThisMonth
    );

    // 2026-12-27 is Sunday; with Monday start (1), week ends on today, so Monday is ThisMonth.
    let end_of_mon_week = DateWindows::parse("2026-12-27", 1).unwrap();
    assert_eq!(end_of_mon_week.week_starts_on(), Some(d("2026-12-21")));
    assert_eq!(end_of_mon_week.week_ends_on(), Some(d("2026-12-27")));
    assert_eq!(
        end_of_mon_week.classify(Some(d("2026-12-26")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        end_of_mon_week.classify(Some(d("2026-12-27")), false),
        DueWindow::Today
    );
    assert_eq!(
        end_of_mon_week.classify(Some(d("2026-12-28")), false),
        DueWindow::ThisMonth
    );

    // With Sunday start (7) on Monday 2026-12-21, week is 2026-12-20..=2026-12-26.
    // Sunday 2026-12-20 is inside the calendar week, but < today so open items are Overdue.
    let sun_start = DateWindows::parse("2026-12-21", 7).unwrap();
    assert_eq!(sun_start.week_starts_on(), Some(d("2026-12-20")));
    assert_eq!(sun_start.week_ends_on(), Some(d("2026-12-26")));
    assert!(sun_start.in_calendar_week(d("2026-12-20")));
    assert_eq!(
        sun_start.classify(Some(d("2026-12-20")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        sun_start.classify(Some(d("2026-12-26")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        sun_start.classify(Some(d("2026-12-27")), false),
        DueWindow::ThisMonth
    );

    // Mid-week start (Wednesday = 3) on Monday 2026-12-21: week is 2026-12-16..=2026-12-22.
    let wed_start = DateWindows::parse("2026-12-21", 3).unwrap();
    assert_eq!(wed_start.week_starts_on(), Some(d("2026-12-16")));
    assert_eq!(wed_start.week_ends_on(), Some(d("2026-12-22")));
    assert_eq!(
        wed_start.classify(Some(d("2026-12-22")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        wed_start.classify(Some(d("2026-12-23")), false),
        DueWindow::ThisMonth
    );
}

#[test]
fn classifies_month_and_year_boundaries_including_cross_month_weeks() {
    // 2026-12-30 is Wednesday; Monday-start week spans 2026-12-28..=2027-01-03.
    let year_end = DateWindows::parse("2026-12-30", 1).unwrap();
    assert_eq!(year_end.month_starts_on(), d("2026-12-01"));
    assert_eq!(year_end.month_ends_on(), d("2026-12-31"));
    assert_eq!(year_end.week_starts_on(), Some(d("2026-12-28")));
    assert_eq!(year_end.week_ends_on(), Some(d("2027-01-03")));

    assert_eq!(
        year_end.classify(Some(d("2026-12-29")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        year_end.classify(Some(d("2026-12-31")), false),
        DueWindow::ThisWeek
    );
    // 2027-01-01..=2027-01-03 are in ThisWeek even though they lie in next month/year.
    assert!(year_end.in_calendar_week(d("2027-01-02")));
    assert!(!year_end.in_calendar_month(d("2027-01-02")));
    assert_eq!(
        year_end.classify(Some(d("2027-01-02")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        year_end.classify(Some(d("2027-01-03")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        year_end.classify(Some(d("2027-01-04")), false),
        DueWindow::Later
    );

    // 2026-12-01 is Tuesday; Monday-start week is 2026-11-30..=2026-12-06.
    let month_start = DateWindows::parse("2026-12-01", 1).unwrap();
    assert!(month_start.in_calendar_week(d("2026-11-30")));
    assert!(!month_start.in_calendar_month(d("2026-11-30")));
    assert_eq!(
        month_start.classify(Some(d("2026-11-30")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        month_start.classify(Some(d("2026-12-06")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        month_start.classify(Some(d("2026-12-07")), false),
        DueWindow::ThisMonth
    );
    assert_eq!(
        month_start.classify(Some(d("2026-12-31")), false),
        DueWindow::ThisMonth
    );
    assert_eq!(
        month_start.classify(Some(d("2027-01-01")), false),
        DueWindow::Later
    );
}

#[test]
fn classifies_leap_day_and_century_february_boundaries() {
    // 2024-02-29 is Thursday (leap day). Week is 2024-02-26..=2024-03-03.
    let leap_today = DateWindows::parse("2024-02-29", 1).unwrap();
    assert_eq!(leap_today.month_ends_on(), d("2024-02-29"));
    assert_eq!(
        leap_today.classify(Some(d("2024-02-28")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        leap_today.classify(Some(d("2024-02-29")), false),
        DueWindow::Today
    );
    assert_eq!(
        leap_today.classify(Some(d("2024-03-01")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        leap_today.classify(Some(d("2024-03-04")), false),
        DueWindow::Later
    );

    // Day after leap day: 2024-02-29 is one day overdue on 2024-03-01.
    let after_leap = DateWindows::parse("2024-03-01", 1).unwrap();
    assert_eq!(
        after_leap.classify(Some(d("2024-02-29")), false),
        DueWindow::Overdue
    );

    // Earlier in leap February: leap day falls in ThisMonth.
    let early_leap_feb = DateWindows::parse("2024-02-01", 1).unwrap();
    assert_eq!(early_leap_feb.month_ends_on(), d("2024-02-29"));
    assert_eq!(
        early_leap_feb.classify(Some(d("2024-02-29")), false),
        DueWindow::ThisMonth
    );

    // Century rules: 2000 is leap (29 days), 2100 is non-leap (28 days).
    assert_eq!(
        DateWindows::parse("2000-02-01", 1).unwrap().month_ends_on(),
        d("2000-02-29")
    );
    assert_eq!(
        DateWindows::parse("2100-02-01", 1).unwrap().month_ends_on(),
        d("2100-02-28")
    );

    // Extreme calendar bounds 0001-01-01 (Monday) and 9999-12-31 do not overflow or panic.
    let min_windows = DateWindows::parse("0001-01-01", 7).unwrap();
    assert_eq!(min_windows.week_starts_on(), None);
    assert_eq!(min_windows.week_ends_on(), Some(d("0001-01-06")));
    assert_eq!(
        min_windows.classify(Some(d("0001-01-01")), false),
        DueWindow::Today
    );
    assert_eq!(
        min_windows.classify(Some(d("0001-01-02")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        min_windows.classify(Some(d("0001-01-06")), false),
        DueWindow::ThisWeek
    );
    assert_eq!(
        min_windows.classify(Some(d("0001-01-07")), false),
        DueWindow::ThisMonth
    );

    let max_windows = DateWindows::parse("9999-12-31", 1).unwrap();
    assert_eq!(max_windows.week_ends_on(), None);
    assert_eq!(
        max_windows.classify(Some(d("9999-12-30")), false),
        DueWindow::Overdue
    );
    assert_eq!(
        max_windows.classify(Some(d("9999-12-31")), false),
        DueWindow::Today
    );
}

#[test]
fn handles_no_date_and_completed_items_without_marking_completed_overdue() {
    let windows = DateWindows::parse("2026-12-21", 1).unwrap();

    assert_eq!(windows.classify(None, false), DueWindow::NoDate);
    assert!(!DueWindow::NoDate.is_overdue());

    for due in [
        Some(d("2026-12-10")),
        Some(d("2026-12-20")),
        Some(d("2026-12-21")),
        Some(d("2026-12-23")),
        Some(d("2026-12-30")),
        Some(d("2027-01-15")),
        None,
    ] {
        let classified = windows.classify(due, true);
        assert_eq!(classified, DueWindow::Completed);
        assert!(!classified.is_overdue());
    }
    assert!(windows.classify(Some(d("2026-12-20")), false).is_overdue());
}

#[test]
fn orders_overdue_first_with_dated_before_undated_before_completed_and_deterministic_ties() {
    let windows = DateWindows::parse("2026-12-21", 1).unwrap();

    let expected = [
        DueKey {
            due_on: Some(d("2026-12-15")),
            completed: false,
            tie: "overdue-older",
        },
        DueKey {
            due_on: Some(d("2026-12-20")),
            completed: false,
            tie: "overdue-1d-a",
        },
        DueKey {
            due_on: Some(d("2026-12-20")),
            completed: false,
            tie: "overdue-1d-b",
        },
        DueKey {
            due_on: Some(d("2026-12-21")),
            completed: false,
            tie: "today-a",
        },
        DueKey {
            due_on: Some(d("2026-12-21")),
            completed: false,
            tie: "today-b",
        },
        DueKey {
            due_on: Some(d("2026-12-23")),
            completed: false,
            tie: "week-earlier",
        },
        DueKey {
            due_on: Some(d("2026-12-27")),
            completed: false,
            tie: "week-end",
        },
        DueKey {
            due_on: Some(d("2026-12-29")),
            completed: false,
            tie: "month",
        },
        DueKey {
            due_on: Some(d("2027-01-05")),
            completed: false,
            tie: "later",
        },
        DueKey {
            due_on: None,
            completed: false,
            tie: "no-date-a",
        },
        DueKey {
            due_on: None,
            completed: false,
            tie: "no-date-b",
        },
        DueKey {
            due_on: Some(d("2026-12-18")),
            completed: true,
            tie: "done-past",
        },
        DueKey {
            due_on: Some(d("2026-12-21")),
            completed: true,
            tie: "done-today-a",
        },
        DueKey {
            due_on: Some(d("2026-12-21")),
            completed: true,
            tie: "done-today-b",
        },
        DueKey {
            due_on: None,
            completed: true,
            tie: "done-no-date",
        },
    ];

    // Sorting a reversed copy and an interleaved copy must yield the exact expected sequence.
    let mut reversed = expected.to_vec();
    reversed.reverse();
    reversed.sort_by(|a, b| windows.compare(a, b));
    assert_eq!(reversed, expected);

    let mut interleaved = vec![
        expected[14],
        expected[7],
        expected[2],
        expected[9],
        expected[0],
        expected[12],
        expected[4],
        expected[1],
        expected[10],
        expected[6],
        expected[13],
        expected[3],
        expected[8],
        expected[11],
        expected[5],
    ];
    interleaved.sort_by(|a, b| windows.compare(a, b));
    assert_eq!(interleaved, expected);

    // Total-order sanity: every pair obeys antisymmetry and transitivity.
    for (i, left) in expected.iter().enumerate() {
        assert_eq!(windows.compare(left, left), Ordering::Equal);
        for (j, right) in expected.iter().enumerate() {
            assert_eq!(windows.compare(left, right), i.cmp(&j));
        }
    }
}
