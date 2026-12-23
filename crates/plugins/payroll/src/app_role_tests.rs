//! Every payroll action must work with only the grants `deploy/init-app.sh` gives the app role.
use crate::actions::export::{self, ExportFormat, ExportInput};
use crate::actions::pay_item::{self, Kind, PayItemInput};
use crate::actions::run::{self as runs, CreateInput, InputSetInput, RunRef};
use crate::actions::salary::{self, Field, RevealInput, SalaryInput};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_whole_flow_runs_with_the_apps_least_privilege_grants(pool: PgPool) {
    fixture(&pool).await;
    let app = as_app(&pool).await;
    let boss = ctx(&app, &OWNER_HASH);
    let mate = ctx(&app, &MATE_HASH);
    let staff = ctx(&app, &OUTSIDER_HASH);

    let mut first = None;
    for (name, label, kind, formula) in ITEMS {
        let id = run::<pay_item::Save>(
            &boss,
            PayItemInput {
                id: None,
                name: name.into(),
                label: label.into(),
                kind,
                formula: formula.into(),
                active: true,
            },
        )
        .await
        .unwrap();
        first.get_or_insert(id);
    }
    run::<pay_item::Save>(
        &boss,
        PayItemInput {
            id: first,
            name: "base".into(),
            label: "Basic salary".into(),
            kind: Kind::Earning,
            formula: "salary".into(),
            active: true,
        },
    )
    .await
    .unwrap();
    for (person, pay, _, _) in STAFF {
        for _ in 0..2 {
            run::<salary::Set>(
                &boss,
                SalaryInput {
                    person,
                    salary: pay,
                    bank_account: Some("12345678".into()),
                    bank_sort_code: Some("12-34-56".into()),
                },
            )
            .await
            .unwrap();
        }
    }
    let shown = run::<salary::Reveal>(
        &boss,
        RevealInput {
            person: MATE,
            field: Field::Salary,
        },
    )
    .await
    .unwrap();
    assert_eq!(shown.value, "254999");

    let id = run::<runs::Create>(
        &boss,
        CreateInput {
            period: "2027-01".into(),
        },
    )
    .await
    .unwrap();
    for (person, _, overtime, sales) in STAFF {
        for (name, value) in [("overtime_hours", overtime), ("sales", sales)] {
            for value in [value + 1, value] {
                run::<runs::InputSet>(
                    &boss,
                    InputSetInput {
                        run: id,
                        person,
                        name: name.into(),
                        value,
                    },
                )
                .await
                .unwrap();
            }
        }
    }
    let r = RunRef { run: id };
    run::<runs::Calculate>(&boss, r).await.unwrap();
    run::<runs::Calculate>(&boss, r).await.unwrap();
    run::<runs::Submit>(&boss, r).await.unwrap();
    run::<runs::Reopen>(&mate, r).await.unwrap();
    run::<runs::Calculate>(&boss, r).await.unwrap();
    run::<runs::Submit>(&boss, r).await.unwrap();
    run::<runs::Approve>(&mate, r).await.unwrap();
    run::<runs::Lock>(&mate, r).await.unwrap();
    let out = run::<export::Csv>(
        &boss,
        ExportInput {
            run: id,
            format: ExportFormat::ProviderCsv,
        },
    )
    .await
    .unwrap();
    assert_eq!(out.rows, 3);

    assert_eq!(crate::queries::list_runs(&boss).await.unwrap().len(), 1);
    assert_eq!(
        crate::queries::list_pay_items(&boss).await.unwrap().len(),
        5
    );
    crate::queries::payslip_pdf(&staff, id, OUTSIDER)
        .await
        .unwrap();
    crate::queries::payslip(&boss, id, OWNER).await.unwrap();
}

/// Decision 0048: even a query that forgets its company filter sees only the acting company's
/// pay rows, and a statement run with nothing bound sees none.
#[sqlx::test(migrations = "../../../migrations/core")]
async fn row_security_hides_pay_rows_from_other_companies_and_unbound_sessions(pool: PgPool) {
    fixture(&pool).await;
    let app = as_app(&pool).await;
    let boss = ctx(&app, &OWNER_HASH);
    run::<salary::Set>(
        &boss,
        SalaryInput {
            person: OWNER,
            salary: 300_000,
            bank_account: None,
            bank_sort_code: None,
        },
    )
    .await
    .unwrap();

    let count = |setting: Option<&'static str>| {
        let app = app.clone();
        async move {
            let mut tx = app.begin().await.unwrap();
            if let Some(value) = setting {
                sqlx::query("SELECT set_config('app.company', $1, true)")
                    .bind(value)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
            }
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM payroll_salary")
                .fetch_one(&mut *tx)
                .await
                .unwrap()
        }
    };
    assert_eq!(count(None).await, 0, "nothing bound shows no rows");
    assert_eq!(count(Some("")).await, 0);
    assert_eq!(
        count(Some("00000000-0000-0000-0000-0000000000b2")).await,
        0,
        "another company's setting shows no rows"
    );
    assert_eq!(count(Some("00000000-0000-0000-0000-0000000000a1")).await, 1);

    let mut tx = app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.company', '00000000-0000-0000-0000-0000000000b2', true)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let write = sqlx::query(
        "INSERT INTO payroll_pay_item (id, created_by, company_id, name, label, kind, formula, position) \
         VALUES (gen_random_uuid(), $1, '00000000-0000-0000-0000-0000000000a1', 'x', 'x', 'earning', '1', 99)",
    )
    .bind(OWNER)
    .execute(&mut *tx)
    .await;
    assert!(write.is_err(), "a write into another company is refused");
}
