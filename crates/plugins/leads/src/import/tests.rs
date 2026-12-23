use super::*;
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

#[test]
fn the_parser_handles_quotes_blank_lines_and_crlf() {
    let rows = parse(
        "\u{feff}Name,Email\r\n\"Ann, \"\"A\"\" Example\",a@x.y\r\n\r\n\"Multi\nline\",b@x.y\n",
    )
    .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], (1, vec!["Name".into(), "Email".into()]));
    assert_eq!(
        rows[1],
        (2, vec!["Ann, \"A\" Example".into(), "a@x.y".into()])
    );
    assert_eq!(rows[2].0, 4);
    assert_eq!(rows[2].1[0], "Multi\nline");
    assert_eq!(parse("a,\"b"), None);
}

async fn pipeline(pool: &PgPool) -> Uuid {
    let stage = |n: &str, kind| StageInput {
        id: None,
        name: n.into(),
        kind,
    };
    run::<Save>(
        &ctx(pool, &OWNER_HASH),
        PipelineInput {
            id: None,
            name: "Weddings".into(),
            stages: vec![
                stage("New", StageKind::Open),
                stage("Booked", StageKind::Won),
                stage("Not now", StageKind::Lost),
            ],
        },
    )
    .await
    .unwrap()
}

async fn day(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + 2,'YYYY-MM-DD')")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn input(pipeline: Uuid, csv: &str, follow_up: String) -> ImportInput {
    ImportInput {
        pipeline,
        source: None,
        csv: csv.into(),
        name_column: "name".into(),
        email_column: Some(" Email ".into()),
        phone_column: Some("phone".into()),
        next_follow_up_on: follow_up,
        round_robin: false,
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM leads_lead),
         (SELECT count(*) FROM event WHERE kind='lead.created'),
         (SELECT count(*) FROM audit_entry WHERE action='leads.import_csv')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn good_rows_become_leads_and_bad_rows_are_reported_by_line(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let csv = "Name,EMAIL,Phone,Notes\n\
        Ann Example,ann@example.invalid,,x\n\
        ,nobody@example.invalid,,x\n\
        Bob Example,not an email,,x\n\
        Cy Example,,call me,x\n\
        Di Example,,,x\n\
        Ed Example,ed@example.invalid,020 7946 0018\n\
        Flo Example,flo@example.invalid,020 7946 0018,x\n";
    let report = run::<Import>(&ctx(&pool, &OWNER_HASH), input(p, csv, day(&pool).await))
        .await
        .unwrap();
    assert_eq!(report.created, 2);
    assert_eq!(
        report.rejected,
        [
            Rejected {
                line: 3,
                reason: "missing_name"
            },
            Rejected {
                line: 4,
                reason: "bad_email"
            },
            Rejected {
                line: 5,
                reason: "bad_phone"
            },
            Rejected {
                line: 6,
                reason: "no_contact"
            },
            Rejected {
                line: 7,
                reason: "wrong_column_count"
            },
        ]
    );
    // One audit entry for the whole import, one event per lead.
    assert_eq!(counts(&pool).await, (2, 2, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn imported_duplicates_are_flagged_and_follow_up_is_set(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let csv = "name,email,phone\nAnn,ann@example.invalid,\nAnn again,ANN@example.invalid,\n";
    let follow_up = day(&pool).await;
    run::<Import>(&ctx(&pool, &OWNER_HASH), input(p, csv, follow_up.clone()))
        .await
        .unwrap();
    let flags: i64 = sqlx::query_scalar("SELECT count(*) FROM leads_duplicate")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(flags, 1);
    let dates: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT next_follow_up_on::text FROM leads_lead")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(dates, [follow_up]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_bad_file_or_mapping_is_refused_without_writing(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let good = "name,email,phone\nAnn,ann@example.invalid,\n";
    let mut wrong_header = input(p, good, day(&pool).await);
    wrong_header.name_column = "full name".into();
    let past: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date - 1,'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    for bad in [
        wrong_header,
        input(p, "name,email\n\"open,quote\n", day(&pool).await),
        input(p, "", day(&pool).await),
        input(p, good, past),
    ] {
        assert_eq!(run::<Import>(&c, bad).await, Err(ActionError::Invalid));
    }
    let mut huge = input(p, good, day(&pool).await);
    huge.csv = "x".repeat(CSV_MAX_BYTES + 1);
    assert_eq!(run::<Import>(&c, huge).await, Err(ActionError::TooLarge));
    let many = format!(
        "name,email,phone\n{}",
        "Ann,a@example.invalid,\n".repeat(ROWS_MAX + 1)
    );
    assert_eq!(
        run::<Import>(&c, input(p, &many, day(&pool).await)).await,
        Err(ActionError::TooLarge)
    );
    assert_eq!(counts(&pool).await, (0, 0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn round_robin_import_needs_company_scope_and_spreads_the_leads(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let csv = "name,email,phone\nA,a@example.invalid,\nB,b@example.invalid,\nC,c@example.invalid,\nD,d@example.invalid,\n";
    let mut wanted = input(p, csv, day(&pool).await);
    wanted.round_robin = true;
    run::<Import>(&ctx(&pool, &OWNER_HASH), wanted.clone())
        .await
        .unwrap();
    let owners: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT owner_id,count(*) FROM leads_lead GROUP BY owner_id ORDER BY owner_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(owners, [(OWNER, 2), (MATE, 2)]);
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability LIKE 'leads.%'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Import>(&ctx(&pool, &OWNER_HASH), wanted).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_companys_pipeline_is_not_found_and_no_capability_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let csv = "name,email,phone\nA,a@example.invalid,\n";
    assert_eq!(
        run::<Import>(&ctx(&pool, &OUTSIDER_HASH), input(p, csv, day(&pool).await)).await,
        Err(ActionError::Denied)
    );
    foreign_company(&pool).await;
    sqlx::query("UPDATE leads_pipeline SET company_id='00000000-0000-0000-0000-0000000000a2'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Import>(&ctx(&pool, &OWNER_HASH), input(p, csv, day(&pool).await)).await,
        Err(ActionError::NotFound)
    );
}
