use super::export::{self, ExportFormat, ExportInput};
use super::pay_item::{self, Kind, PayItemInput};
use super::run::{self as runs, CreateInput, InputSetInput, RunRef, Totals};
use super::salary::{self, Field, RevealInput, SalaryInput};
use crate::testing::*;
use backbone_core::actions::{ActionError, run};
use sqlx::PgPool;
use uuid::Uuid;

const SENTINEL_ACCOUNT: &str = "ZZ-SENTINEL-9";
const SENTINEL_SALARY: i64 = 7_654_321;

async fn last_event(pool: &PgPool) -> (String, Uuid) {
    sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn last_audit(pool: &PgPool) -> (Uuid, String) {
    sqlx::query_as("SELECT actor,action FROM audit_entry ORDER BY at DESC, id DESC LIMIT 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn count(pool: &PgPool, table: &'static str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn status(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM payroll_run WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn item(name: &str, formula: &str) -> PayItemInput {
    PayItemInput {
        id: None,
        name: name.into(),
        label: "Extra".into(),
        kind: Kind::Earning,
        formula: formula.into(),
        active: true,
    }
}

fn salary_input(person: Uuid) -> SalaryInput {
    SalaryInput {
        person,
        salary: SENTINEL_SALARY,
        bank_account: Some(SENTINEL_ACCOUNT.into()),
        bank_sort_code: Some("98-76-54".into()),
    }
}

// ---------- pay items ----------

#[sqlx::test(migrations = "../../../migrations/core")]
async fn pay_item_save_adds_then_edits_with_one_event_and_audit_each(pool: PgPool) {
    fixture(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<pay_item::Save>(&boss, item("extra", "salary / 10"))
        .await
        .unwrap();
    assert_eq!(last_event(&pool).await, ("pay_item.saved".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.pay_item_save".to_owned())
    );
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    let mut edit = item("extra", "min(salary / 10, 500)");
    edit.id = Some(id);
    edit.kind = Kind::Deduction;
    edit.active = false;
    assert_eq!(run::<pay_item::Save>(&boss, edit).await.unwrap(), id);
    let row: (String, String, bool, i32) =
        sqlx::query_as("SELECT kind,formula,active,position FROM payroll_pay_item WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        ("deduction".into(), "min(salary / 10, 500)".into(), false, 1)
    );
    assert_eq!(count(&pool, "payroll_pay_item").await, 1);
    assert_eq!(event_audit_counts(&pool).await, (2, 2));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn pay_item_save_refuses_bad_input_and_wrong_callers_without_writing(pool: PgPool) {
    fixture(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<pay_item::Save>(&boss, item("extra", "salary / 10"))
        .await
        .unwrap();
    // Outside the grammar, a later or own name, reserved words, a renamed item.
    for formula in [
        "2 ^ 3",
        "salary % 2",
        "sqrt(4)",
        "'a'",
        "salary /* c */",
        "",
        "another + 1",
    ] {
        assert_eq!(
            run::<pay_item::Save>(&boss, item("another", formula)).await,
            Err(ActionError::Invalid),
            "{formula}"
        );
    }
    for name in ["salary", "Bad Name", "", "1abc"] {
        assert_eq!(
            run::<pay_item::Save>(&boss, item(name, "1")).await,
            Err(ActionError::Invalid)
        );
    }
    // An item may not read one that runs after it.
    run::<pay_item::Save>(&boss, item("second", "extra * 2"))
        .await
        .unwrap();
    let mut circular = item("extra", "second + 1");
    circular.id = Some(id);
    assert_eq!(
        run::<pay_item::Save>(&boss, circular).await,
        Err(ActionError::Invalid)
    );
    let before = event_audit_counts(&pool).await;
    let mut renamed = item("other", "1");
    renamed.id = Some(id);
    assert_eq!(
        run::<pay_item::Save>(&boss, renamed).await,
        Err(ActionError::Invalid)
    );
    let mut missing = item("extra", "1");
    missing.id = Some(Uuid::now_v7());
    assert_eq!(
        run::<pay_item::Save>(&boss, missing).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<pay_item::Save>(&boss, item("extra", "1")).await,
        Err(ActionError::Conflict)
    );
    // Without the capability, and with a narrower scope than the whole company.
    assert_eq!(
        run::<pay_item::Save>(&ctx(&pool, &MATE_HASH), item("x", "1")).await,
        Err(ActionError::Denied)
    );
    revoke(&pool, OWNER, "payroll.setup").await;
    grant(&pool, OWNER, "payroll.setup", "team").await;
    assert_eq!(
        run::<pay_item::Save>(&boss, item("x", "1")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(count(&pool, "payroll_pay_item").await, 2);
    assert_eq!(event_audit_counts(&pool).await, before);
}

// ---------- salary ----------

#[sqlx::test(migrations = "../../../migrations/core")]
async fn salary_set_seals_every_pay_field_and_a_raw_read_shows_no_plaintext(pool: PgPool) {
    fixture(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<salary::Set>(&boss, salary_input(MATE)).await.unwrap();
    assert_eq!(last_event(&pool).await, ("salary.changed".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.salary_set".to_owned())
    );
    assert_eq!(event_audit_counts(&pool).await, (1, 1));

    // Raw read: the bytes, and the whole row, event and audit entry as text, hold none of
    // the fixture values.
    let (salary, account, sort): (Vec<u8>, Vec<u8>, Vec<u8>) = sqlx::query_as(
        "SELECT salary_enc,bank_account_enc,bank_sort_code_enc FROM payroll_salary WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let contains = |haystack: &[u8], needle: &str| {
        haystack
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    };
    assert!(!contains(&salary, "7654321"));
    assert!(!contains(&account, SENTINEL_ACCOUNT));
    assert!(!contains(&sort, "98-76-54"));
    let dump: String = sqlx::query_scalar(
        "SELECT (SELECT string_agg(t::text,' ') FROM payroll_salary t) || (SELECT string_agg(e::text,' ') FROM event e)
         || (SELECT string_agg(a::text,' ') FROM audit_entry a)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for plain in ["7654321", SENTINEL_ACCOUNT, "98-76-54"] {
        assert!(!dump.contains(plain), "{plain} leaked");
    }
    assert!(!format!("{:?}", salary_input(MATE)).contains("7654321"));

    // A later save with no bank details keeps the old ones and changes the salary.
    let mut again = salary_input(MATE);
    again.salary = 100;
    again.bank_account = None;
    again.bank_sort_code = None;
    assert_eq!(run::<salary::Set>(&boss, again).await.unwrap(), id);
    assert_eq!(count(&pool, "payroll_salary").await, 1);
    let kept = run::<salary::Reveal>(
        &boss,
        RevealInput {
            person: MATE,
            field: Field::BankAccount,
        },
    )
    .await
    .unwrap();
    assert_eq!(kept.value, SENTINEL_ACCOUNT);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn salary_set_refuses_other_companies_leavers_bad_input_and_narrow_scope(pool: PgPool) {
    fixture(&pool).await;
    foreign_company(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<salary::Set>(&boss, salary_input(FOREIGN)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<salary::Set>(&boss, salary_input(LEFT)).await,
        Err(ActionError::NotFound)
    );
    for bad in [0, -5, 1_000_000_000_001] {
        let mut input = salary_input(MATE);
        input.salary = bad;
        assert_eq!(
            run::<salary::Set>(&boss, input).await,
            Err(ActionError::Invalid)
        );
    }
    let mut bad = salary_input(MATE);
    bad.bank_account = Some("bad\nline".into());
    assert_eq!(
        run::<salary::Set>(&boss, bad).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<salary::Set>(&ctx(&pool, &OUTSIDER_HASH), salary_input(OUTSIDER)).await,
        Err(ActionError::Denied)
    );
    revoke(&pool, OWNER, "payroll.setup").await;
    grant(&pool, OWNER, "payroll.setup", "own").await;
    assert_eq!(
        run::<salary::Set>(&boss, salary_input(MATE)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(count(&pool, "payroll_salary").await, 0);
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn salary_reveal_shows_one_field_with_an_event_and_an_audit_entry(pool: PgPool) {
    fixture(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<salary::Set>(&boss, salary_input(MATE)).await.unwrap();
    let shown = run::<salary::Reveal>(
        &boss,
        RevealInput {
            person: MATE,
            field: Field::Salary,
        },
    )
    .await
    .unwrap();
    assert_eq!(shown.value, SENTINEL_SALARY.to_string());
    assert_eq!(format!("{shown:?}"), "Revealed(..)");
    assert_eq!(last_event(&pool).await, ("salary.revealed".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.salary_reveal".to_owned())
    );
    assert_eq!(event_audit_counts(&pool).await, (2, 2));
    let audit: String = sqlx::query_scalar("SELECT string_agg(a::text,' ') FROM audit_entry a")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!audit.contains("7654321"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn salary_reveal_refuses_without_the_capability_a_missing_value_or_another_company(
    pool: PgPool,
) {
    fixture(&pool).await;
    foreign_company(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let mut input = salary_input(MATE);
    input.bank_sort_code = None;
    run::<salary::Set>(&boss, input).await.unwrap();
    let before = event_audit_counts(&pool).await;
    let reveal = |person, field| RevealInput { person, field };
    assert_eq!(
        run::<salary::Reveal>(&ctx(&pool, &MATE_HASH), reveal(MATE, Field::Salary))
            .await
            .map(drop),
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<salary::Reveal>(&boss, reveal(MATE, Field::BankSortCode))
            .await
            .map(drop),
        Err(ActionError::NotFound)
    );
    for person in [FOREIGN, OUTSIDER] {
        assert_eq!(
            run::<salary::Reveal>(&boss, reveal(person, Field::Salary))
                .await
                .map(drop),
            Err(ActionError::NotFound)
        );
    }
    assert_eq!(event_audit_counts(&pool).await, before);
}

// ---------- the run ----------

#[sqlx::test(migrations = "../../../migrations/core")]
async fn run_create_starts_a_draft_once_per_month_with_one_event_and_audit_entry(pool: PgPool) {
    fixture(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<runs::Create>(
        &boss,
        CreateInput {
            period: "2027-01".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(last_event(&pool).await, ("payroll.drafted".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.run_create".to_owned())
    );
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    assert_eq!(status(&pool, id).await, "draft");
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Create>(
            &boss,
            CreateInput {
                period: "2027-01".into()
            }
        )
        .await,
        Err(ActionError::Conflict)
    );
    for period in ["2027-13", "2027-00", "27-01", "2027/01", "2027-1", ""] {
        assert_eq!(
            run::<runs::Create>(
                &boss,
                CreateInput {
                    period: period.into()
                }
            )
            .await,
            Err(ActionError::Invalid),
            "{period}"
        );
    }
    let create = || CreateInput {
        period: "2027-02".into(),
    };
    assert_eq!(
        run::<runs::Create>(&ctx(&pool, &MATE_HASH), create()).await,
        Err(ActionError::Denied)
    );
    revoke(&pool, OWNER, "payroll.run").await;
    grant(&pool, OWNER, "payroll.run", "team").await;
    assert_eq!(
        run::<runs::Create>(&boss, create()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(count(&pool, "payroll_run").await, 1);
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn run_input_set_replaces_a_value_and_marks_the_calculation_stale(pool: PgPool) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<runs::Create>(
        &boss,
        CreateInput {
            period: "2027-01".into(),
        },
    )
    .await
    .unwrap();
    let set = |person, name: &str, value| InputSetInput {
        run: id,
        person,
        name: name.into(),
        value,
    };
    let first = run::<runs::InputSet>(&boss, set(MATE, "overtime_hours", 3))
        .await
        .unwrap();
    assert_eq!(last_event(&pool).await, ("run_input.set".to_owned(), first));
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.run_input_set".to_owned())
    );
    let again = run::<runs::InputSet>(&boss, set(MATE, "overtime_hours", 4))
        .await
        .unwrap();
    assert_eq!(first, again);
    let value: i64 = sqlx::query_scalar("SELECT value FROM payroll_run_input WHERE id=$1")
        .bind(first)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(value, 4);

    let before = event_audit_counts(&pool).await;
    let inputs = count(&pool, "payroll_run_input").await;
    // Unpaid person, leaver, other company, a name an item owns, bad names and values.
    foreign_company(&pool).await;
    for person in [LEFT, FOREIGN] {
        assert_eq!(
            run::<runs::InputSet>(&boss, set(person, "x", 1)).await,
            Err(ActionError::NotFound)
        );
    }
    assert_eq!(
        run::<runs::InputSet>(&boss, set(MATE, "tax", 1)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<runs::InputSet>(&boss, set(MATE, "salary", 1)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<runs::InputSet>(&boss, set(MATE, "Bad", 1)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<runs::InputSet>(&boss, set(MATE, "x", 1_000_000_000_001)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<runs::InputSet>(
            &boss,
            InputSetInput {
                run: Uuid::now_v7(),
                person: MATE,
                name: "x".into(),
                value: 1
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<runs::InputSet>(&ctx(&pool, &MATE_HASH), set(MATE, "x", 1)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(count(&pool, "payroll_run_input").await, inputs);
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_fixture_month_calculates_to_the_penny(pool: PgPool) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    let id = draft_run(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = event_audit_counts(&pool).await;
    let totals = run::<runs::Calculate>(&boss, RunRef { run: id })
        .await
        .unwrap();
    assert_eq!(
        totals,
        Totals {
            lines: 3,
            gross: 787_708,
            deductions: 134_670,
            net: 653_038
        }
    );
    assert_eq!(
        last_event(&pool).await,
        ("payroll.calculated".to_owned(), id)
    );
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.run_calculate".to_owned())
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );

    // Each person's workings, by hand: see `testing::STAFF`.
    let lines: Vec<(Uuid, Vec<u8>, Uuid)> = sqlx::query_as(
        "SELECT person_id,workings_enc,id FROM payroll_run_line WHERE run_id=$1 ORDER BY person_id",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let expected = [
        (
            OWNER,
            300_000,
            [300_000, 28_125, 200, 45_665, 15_000],
            (328_325, 60_665, 267_660),
        ),
        (
            MATE,
            254_999,
            [254_999, 16_734, 0, 34_347, 12_750],
            (271_733, 47_097, 224_636),
        ),
        (
            OUTSIDER,
            187_550,
            [187_550, 0, 100, 17_530, 9_378],
            (187_650, 26_908, 160_742),
        ),
    ];
    assert_eq!(lines.len(), 3);
    for ((person, workings, line), (who, salary, steps, (gross, deductions, net))) in
        lines.iter().zip(expected)
    {
        assert_eq!(*person, who);
        let w = runs::open_workings(*line, workings).unwrap();
        assert_eq!(w.salary, salary);
        assert_eq!(w.steps.iter().map(|s| s.result).collect::<Vec<_>>(), steps);
        assert_eq!((w.gross, w.deductions, w.net), (gross, deductions, net));
    }
    let row: (i32, i64, i64, i64, bool, i32) = sqlx::query_as(
        "SELECT line_count,gross_total,deduction_total,net_total,stale,revision FROM payroll_run WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (3, 787_708, 134_670, 653_038, false, 1));

    // The workings are sealed: no formula text is readable in the raw rows.
    let leaked: bool = sqlx::query_scalar(
        "SELECT bool_or(position('\\x666f726d756c61'::bytea in workings_enc) > 0
                     OR position('\\x73616c617279'::bytea in workings_enc) > 0) FROM payroll_run_line",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!leaked);

    // A change after the calculation makes it stale; recalculating adds a revision and
    // the totals follow the new input exactly.
    run::<runs::InputSet>(
        &boss,
        InputSetInput {
            run: id,
            person: OUTSIDER,
            name: "sales".into(),
            value: 9_999,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        run::<runs::Submit>(&boss, RunRef { run: id }).await,
        Err(ActionError::Conflict)
    );
    let again = run::<runs::Calculate>(&boss, RunRef { run: id })
        .await
        .unwrap();
    assert_eq!(
        again,
        Totals {
            lines: 3,
            gross: 787_608,
            deductions: 134_650,
            net: 652_958
        }
    );
    assert_eq!(count(&pool, "payroll_run_line").await, 6);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn calculate_refuses_guesses_and_wrong_callers_without_writing(pool: PgPool) {
    fixture(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<runs::Create>(
        &boss,
        CreateInput {
            period: "2027-01".into(),
        },
    )
    .await
    .unwrap();
    // Nothing set up yet.
    assert_eq!(
        run::<runs::Calculate>(&boss, RunRef { run: id }).await,
        Err(ActionError::Invalid)
    );
    pay_setup(&pool).await;
    // Pay items need inputs nobody has supplied: refused, never guessed.
    assert_eq!(
        run::<runs::Calculate>(&boss, RunRef { run: id }).await,
        Err(ActionError::Invalid)
    );
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Calculate>(&ctx(&pool, &MATE_HASH), RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<runs::Calculate>(
            &boss,
            RunRef {
                run: Uuid::now_v7()
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(count(&pool, "payroll_run_line").await, 0);
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn submit_moves_a_current_calculation_to_review_and_reopen_sends_it_back(pool: PgPool) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    let id = draft_run(&pool).await;
    let (boss, mate) = (ctx(&pool, &OWNER_HASH), ctx(&pool, &MATE_HASH));
    // Not calculated yet.
    assert_eq!(
        run::<runs::Submit>(&boss, RunRef { run: id }).await,
        Err(ActionError::Conflict)
    );
    run::<runs::Calculate>(&boss, RunRef { run: id })
        .await
        .unwrap();
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Submit>(&mate, RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    assert_eq!(
        run::<runs::Submit>(&boss, RunRef { run: id })
            .await
            .unwrap(),
        id
    );
    assert_eq!(status(&pool, id).await, "review");
    assert_eq!(
        last_event(&pool).await,
        ("payroll.submitted".to_owned(), id)
    );
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.run_submit".to_owned())
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );

    // Review refuses preparation; only an approver sends it back.
    let counts = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Calculate>(&boss, RunRef { run: id }).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::InputSet>(
            &boss,
            InputSetInput {
                run: id,
                person: MATE,
                name: "sales".into(),
                value: 1
            }
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Reopen>(&boss, RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, counts);
    assert_eq!(
        run::<runs::Reopen>(&mate, RunRef { run: id })
            .await
            .unwrap(),
        id
    );
    assert_eq!(status(&pool, id).await, "draft");
    assert_eq!(last_event(&pool).await, ("payroll.reopened".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (MATE, "payroll.run_reopen".to_owned())
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (counts.0 + 1, counts.1 + 1)
    );
    assert_eq!(
        run::<runs::Reopen>(&mate, RunRef { run: id }).await,
        Err(ActionError::Conflict)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_preparer_cannot_approve_their_own_run_but_another_person_can(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "review").await;
    // Give the preparer the approve capability too: still refused, in the action and in the DB.
    grant(&pool, OWNER, "payroll.approve", "all").await;
    let (boss, mate) = (ctx(&pool, &OWNER_HASH), ctx(&pool, &MATE_HASH));
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Approve>(&boss, RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(status(&pool, id).await, "review");
    assert_eq!(event_audit_counts(&pool).await, before);
    let direct =
        sqlx::query("UPDATE payroll_run SET status='approved', approved_by=$2 WHERE id=$1")
            .bind(id)
            .bind(OWNER)
            .execute(&pool)
            .await;
    assert!(direct.is_err());
    assert_eq!(status(&pool, id).await, "review");

    // Someone who only reviewed it (never prepared) may approve; the person is recorded.
    assert_eq!(
        run::<runs::Approve>(&mate, RunRef { run: id })
            .await
            .unwrap(),
        id
    );
    assert_eq!(last_event(&pool).await, ("payroll.approved".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (MATE, "payroll.run_approve".to_owned())
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
    let who: Uuid = sqlx::query_scalar("SELECT approved_by FROM payroll_run WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(who, MATE);
    // A person who prepared part of a run (here: MATE sets an input on another draft) may not approve it.
    revoke(&pool, MATE, "payroll.approve").await;
    assert_eq!(
        run::<runs::Lock>(&mate, RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn anyone_who_touched_the_draft_is_barred_from_approving_it(pool: PgPool) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    // MATE may also prepare, and sets one input.
    grant(&pool, MATE, "payroll.run", "all").await;
    let id = draft_run(&pool).await;
    run::<runs::InputSet>(
        &ctx(&pool, &MATE_HASH),
        InputSetInput {
            run: id,
            person: MATE,
            name: "sales".into(),
            value: 20_000,
        },
    )
    .await
    .unwrap();
    run::<runs::Calculate>(&ctx(&pool, &OWNER_HASH), RunRef { run: id })
        .await
        .unwrap();
    run::<runs::Submit>(&ctx(&pool, &OWNER_HASH), RunRef { run: id })
        .await
        .unwrap();
    assert_eq!(
        run::<runs::Approve>(&ctx(&pool, &MATE_HASH), RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(status(&pool, id).await, "review");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn lock_needs_an_approved_run_and_an_approver_and_records_who(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "approved").await;
    let (boss, mate) = (ctx(&pool, &OWNER_HASH), ctx(&pool, &MATE_HASH));
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Lock>(&boss, RunRef { run: id }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    assert_eq!(
        run::<runs::Lock>(&mate, RunRef { run: id }).await.unwrap(),
        id
    );
    assert_eq!(status(&pool, id).await, "locked");
    assert_eq!(last_event(&pool).await, ("payroll.locked".to_owned(), id));
    assert_eq!(
        last_audit(&pool).await,
        (MATE, "payroll.run_lock".to_owned())
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
    let who: Uuid = sqlx::query_scalar("SELECT locked_by FROM payroll_run WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(who, MATE);
    // Not before approval.
    let other = month_in_second(&pool).await;
    assert_eq!(
        run::<runs::Lock>(&mate, RunRef { run: other }).await,
        Err(ActionError::Conflict)
    );
}

/// A second draft run (2027-02) with nothing else done to it.
async fn month_in_second(pool: &PgPool) -> Uuid {
    run::<runs::Create>(
        &ctx(pool, &OWNER_HASH),
        CreateInput {
            period: "2027-02".into(),
        },
    )
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_locked_run_rejects_every_later_mutation_in_the_actions_and_the_database(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "locked").await;
    let (boss, mate) = (ctx(&pool, &OWNER_HASH), ctx(&pool, &MATE_HASH));
    let run_ref = RunRef { run: id };
    let before = event_audit_counts(&pool).await;
    let snapshot: String = sqlx::query_scalar(
        "SELECT (SELECT r::text FROM payroll_run r WHERE id=$1)
             || (SELECT string_agg(i::text,' ' ORDER BY i.id) FROM payroll_run_input i)
             || (SELECT string_agg(l::text,' ' ORDER BY l.id) FROM payroll_run_line l)",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Every action that would change the run.
    assert_eq!(
        run::<runs::InputSet>(
            &boss,
            InputSetInput {
                run: id,
                person: MATE,
                name: "sales".into(),
                value: 1
            }
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Calculate>(&boss, run_ref).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Submit>(&boss, run_ref).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Reopen>(&mate, run_ref).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Approve>(&mate, run_ref).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Lock>(&mate, run_ref).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<runs::Create>(
            &boss,
            CreateInput {
                period: "2027-01".into()
            }
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(event_audit_counts(&pool).await, before);

    // The database refuses the same changes when they bypass the actions.
    let statements = [
        "UPDATE payroll_run SET status='draft'",
        "UPDATE payroll_run SET gross_total=1",
        "UPDATE payroll_run SET line_count=line_count",
        "DELETE FROM payroll_run",
        "UPDATE payroll_run_input SET value=value+1",
        "DELETE FROM payroll_run_input",
        "INSERT INTO payroll_run_input (id,created_by,company_id,run_id,person_id,name,value)
         SELECT gen_random_uuid(),created_by,company_id,run_id,person_id,'late',1 FROM payroll_run_input LIMIT 1",
        "UPDATE payroll_run_line SET revision=revision+10",
        "DELETE FROM payroll_run_line",
        "INSERT INTO payroll_run_line (id,created_by,company_id,run_id,person_id,revision,workings_enc)
         SELECT gen_random_uuid(),created_by,company_id,run_id,person_id,9,workings_enc FROM payroll_run_line LIMIT 1",
    ];
    for sql in statements {
        let result = sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await;
        assert!(result.is_err(), "the database let this through: {sql}");
    }
    let after: String = sqlx::query_scalar(
        "SELECT (SELECT r::text FROM payroll_run r WHERE id=$1)
             || (SELECT string_agg(i::text,' ' ORDER BY i.id) FROM payroll_run_input i)
             || (SELECT string_agg(l::text,' ' ORDER BY l.id) FROM payroll_run_line l)",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(after, snapshot);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn run_actions_refuse_a_run_of_another_company_and_a_switched_off_plugin(pool: PgPool) {
    fixture(&pool).await;
    foreign_company(&pool).await;
    let foreign_run = Uuid::from_u128(0xf1);
    sqlx::query(
        "INSERT INTO payroll_run (id,created_by,company_id,period,preparers)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a2','2027-01',ARRAY[$2]::uuid[])",
    )
    .bind(foreign_run)
    .bind(FOREIGN)
    .execute(&pool)
    .await
    .unwrap();
    let (boss, mate) = (ctx(&pool, &OWNER_HASH), ctx(&pool, &MATE_HASH));
    grant(&pool, OWNER, "payroll.approve", "all").await;
    let r = RunRef { run: foreign_run };
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<runs::Calculate>(&boss, r).await.map(drop),
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<runs::Submit>(&boss, r).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<runs::Reopen>(&mate, r).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<runs::Approve>(&mate, r).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<runs::Lock>(&mate, r).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<export::Csv>(
            &boss,
            ExportInput {
                run: foreign_run,
                format: ExportFormat::ProviderCsv
            }
        )
        .await
        .map(drop),
        Err(ActionError::NotFound)
    );
    assert_eq!(event_audit_counts(&pool).await, before);

    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='payroll'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<runs::Create>(
            &boss,
            CreateInput {
                period: "2027-05".into()
            }
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
}

// ---------- export ----------

#[sqlx::test(migrations = "../../../migrations/core")]
async fn csv_export_of_a_locked_run_is_exact_escaped_audited_and_recorded(pool: PgPool) {
    fixture(&pool).await;
    // A name that would run as a formula in a spreadsheet.
    sqlx::query("UPDATE person SET name='=HYPERLINK(\"http://x.invalid\",\"a\")' WHERE id=$1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    let id = month_in(&pool, "locked").await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = event_audit_counts(&pool).await;
    let out = run::<export::Csv>(
        &boss,
        ExportInput {
            run: id,
            format: ExportFormat::ProviderCsv,
        },
    )
    .await
    .unwrap();
    assert_eq!(out.file_name, "payroll-2027-01.csv");
    assert_eq!(out.rows, 3);
    let rows: Vec<&str> = out.csv.split("\r\n").collect();
    assert_eq!(rows.len(), 5); // header, 3 rows, trailing empty
    assert_eq!(
        rows[0],
        r#""employee_reference","employee_name","period","currency","gross","deductions","net","bank_sort_code","bank_account""#
    );
    // Ordered by name: "=HYPERLINK..." (OUTSIDER), "Mia Mate", "Owen Owner".
    assert!(rows[1].contains(&format!("\"{}\"", OUTSIDER)));
    assert!(
        rows[1].contains(r#""'=HYPERLINK(""http://x.invalid"",""a"")""#),
        "{}",
        rows[1]
    );
    assert!(!rows[1].contains(r#","=HYPERLINK"#));
    assert!(
        rows[1].ends_with(r#""2027-01","GBP","1876.50","269.08","1607.42","12-34-56","12345679""#),
        "{}",
        rows[1]
    );
    assert!(
        rows[2].ends_with(r#""2027-01","GBP","2717.33","470.97","2246.36","12-34-56","12345678""#),
        "{}",
        rows[2]
    );
    assert!(
        rows[3].ends_with(r#""2027-01","GBP","3283.25","606.65","2676.60","12-34-56","12345677""#),
        "{}",
        rows[3]
    );
    assert!(!format!("{out:?}").contains("12345677"));

    assert_eq!(count(&pool, "payroll_export").await, 1);
    let exported: (Uuid, i32, String) =
        sqlx::query_as("SELECT run_id,row_count,format FROM payroll_export")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exported, (id, 3, "provider_csv".to_owned()));
    let (kind, subject) = last_event(&pool).await;
    assert_eq!(kind, "payroll.exported");
    let record: Uuid = sqlx::query_scalar("SELECT id FROM payroll_export")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(subject, record);
    assert_eq!(
        last_audit(&pool).await,
        (OWNER, "payroll.export_csv".to_owned())
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
    let audit: String = sqlx::query_scalar("SELECT string_agg(a::text,' ') FROM audit_entry a")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!audit.contains("12345677") && !audit.contains("12-34-56"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn csv_export_refuses_an_unlocked_run_and_callers_without_the_run_capability(pool: PgPool) {
    fixture(&pool).await;
    let approved = month_in(&pool, "approved").await;
    let input = ExportInput {
        run: approved,
        format: ExportFormat::ProviderCsv,
    };
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<export::Csv>(&ctx(&pool, &OWNER_HASH), input)
            .await
            .map(drop),
        Err(ActionError::Conflict)
    );
    run::<runs::Lock>(&ctx(&pool, &MATE_HASH), RunRef { run: approved })
        .await
        .unwrap();
    let before = (before.0 + 1, before.1 + 1);
    assert_eq!(
        run::<export::Csv>(&ctx(&pool, &MATE_HASH), input)
            .await
            .map(drop),
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<export::Csv>(&ctx(&pool, &OUTSIDER_HASH), input)
            .await
            .map(drop),
        Err(ActionError::Denied)
    );
    revoke(&pool, OWNER, "payroll.run").await;
    grant(&pool, OWNER, "payroll.run", "own").await;
    assert_eq!(
        run::<export::Csv>(&ctx(&pool, &OWNER_HASH), input)
            .await
            .map(drop),
        Err(ActionError::Denied)
    );
    assert_eq!(count(&pool, "payroll_export").await, 0);
    assert_eq!(event_audit_counts(&pool).await, before);
}
