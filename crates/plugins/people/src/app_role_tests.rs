//! Every people action must work with only the grants `deploy/init-app.sh` gives the app role.
use crate::actions::{approval, attendance, documents, employee, leave, settings};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_whole_flow_runs_with_the_apps_least_privilege_grants(pool: PgPool) {
    fixture(&pool, "all").await;
    grant(&pool, OUTSIDER, "people.leave", "own").await;
    let app = as_app(&pool).await;
    let boss = ctx(&app, &OWNER_HASH);
    let mate = ctx(&app, &MATE_HASH);
    let outsider = ctx(&app, &OUTSIDER_HASH);
    for person in [OWNER, MATE, OUTSIDER] {
        run::<employee::Save>(
            &boss,
            employee::EmployeeInput {
                person,
                job_title: "Clerk".into(),
                manager: None,
                country: Some("GB".into()),
                start_date: "2026-02-02".into(),
            },
        )
        .await
        .unwrap();
    }
    run::<employee::IdentitySet>(
        &boss,
        employee::IdentityInput {
            person: MATE,
            id_number: Some("AB123456C".into()),
            national_insurance: Some("QQ123456C".into()),
        },
    )
    .await
    .unwrap();
    let shown = run::<employee::IdentityReveal>(
        &boss,
        employee::RevealInput {
            person: MATE,
            field: employee::Field::IdNumber,
        },
    )
    .await
    .unwrap();
    assert_eq!(shown.value, "AB123456C");
    crate::queries::get_employee(&boss, MATE).await.unwrap();
    run::<employee::End>(
        &boss,
        employee::EndInput {
            person: OUTSIDER,
            end_date: "2030-01-01".into(),
        },
    )
    .await
    .unwrap();

    run::<attendance::CheckIn>(&mate, attendance::Mark {})
        .await
        .unwrap();
    run::<attendance::CheckOut>(&mate, attendance::Mark {})
        .await
        .unwrap();

    let annual = run::<settings::LeaveTypeSave>(
        &boss,
        settings::LeaveTypeInput {
            id: None,
            name: "Annual".into(),
            paid: true,
            default_days: 20,
        },
    )
    .await
    .unwrap();
    run::<settings::LeaveTypeSave>(
        &boss,
        settings::LeaveTypeInput {
            id: Some(annual),
            name: "Annual leave".into(),
            paid: true,
            default_days: 21,
        },
    )
    .await
    .unwrap();
    let holiday = run::<settings::HolidayAdd>(
        &boss,
        settings::HolidayInput {
            country: "GB".into(),
            on_date: "2027-01-06".into(),
            name: "Midweek Day".into(),
        },
    )
    .await
    .unwrap();
    run::<settings::HolidayRemove>(&boss, settings::HolidayRemoveInput { id: holiday })
        .await
        .unwrap();
    for person in [MATE, OUTSIDER] {
        let set = |days| leave::BalanceInput {
            person,
            leave_type: annual,
            year: 2027,
            allowance_days: days,
        };
        run::<leave::BalanceSet>(&boss, set(10)).await.unwrap();
        run::<leave::BalanceSet>(&boss, set(12)).await.unwrap();
    }
    let ask = |from: &str, to: &str| leave::RequestInput {
        leave_type: annual,
        starts_on: from.into(),
        ends_on: to.into(),
    };
    let first = run::<leave::Request>(&mate, ask("2027-01-04", "2027-01-05"))
        .await
        .unwrap();
    run::<leave::Decide>(
        &boss,
        leave::DecideInput {
            request: first,
            approve: true,
        },
    )
    .await
    .unwrap();
    let second = run::<leave::Request>(&outsider, ask("2027-02-01", "2027-02-02"))
        .await
        .unwrap();
    let issued = run::<approval::Issue>(
        &boss,
        approval::IssueInput {
            request: second,
            approver: MATE,
            valid_hours: 4,
        },
    )
    .await
    .unwrap();
    run::<approval::Use>(
        &mate,
        approval::UseInput {
            token: issued.token,
            approve: true,
        },
    )
    .await
    .unwrap();

    let got = run::<documents::Reserve>(
        &boss,
        documents::ReserveInput {
            person: MATE,
            kind: documents::Kind::Contract,
            name: "contract.pdf".into(),
            size_bytes: 100,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE file_object SET state='ready', detected_type='pdf',
         storage_key=$2, ready_at=now() WHERE id=$1",
    )
    .bind(got.file)
    .bind(backbone_core::upload::ObjectKey::generate().as_str())
    .execute(&pool)
    .await
    .unwrap();
    run::<documents::Fetch>(
        &boss,
        documents::DocumentInput {
            document: got.document,
        },
    )
    .await
    .unwrap();
    run::<documents::Unlink>(
        &boss,
        documents::DocumentInput {
            document: got.document,
        },
    )
    .await
    .unwrap();
}

/// Decision 0048: the app role sees personal rows only for the company bound to the transaction.
#[sqlx::test(migrations = "../../../migrations/core")]
async fn row_security_hides_personal_rows_from_other_companies_and_unbound_sessions(pool: PgPool) {
    fixture(&pool, "all").await;
    let app = as_app(&pool).await;
    let boss = ctx(&app, &OWNER_HASH);
    run::<employee::Save>(
        &boss,
        employee::EmployeeInput {
            person: OWNER,
            job_title: "Clerk".into(),
            manager: None,
            country: Some("GB".into()),
            start_date: "2026-02-02".into(),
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
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM people_employee")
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
}
