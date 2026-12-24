use super::*;
use crate::testing::*;
use backbone_core::actions::retention::{DataType, RetentionInput};
use sqlx::PgPool;

const COMPANY: &str = "00000000-0000-0000-0000-0000000000a1";
const OTHER: &str = "00000000-0000-0000-0000-0000000000a2";

async fn setup(pool: &PgPool) {
    fixture(pool).await;
    grant(pool, OWNER, "admin.settings", "all").await;
}

/// Save a period for one type, in force or not, as the install's administrator would.
async fn period(pool: &PgPool, data_type: DataType, days: i32, in_force: bool) {
    backbone_core::actions::retention::save(
        &ctx(pool, &OWNER_HASH),
        RetentionInput {
            data_type,
            retention_days: days,
            in_force,
            justification: "Agreed with the accountant".into(),
        },
    )
    .await
    .unwrap();
}

/// A locked run for the month `months_ago` months back, with one line, one input and one
/// export record. Seeded around the guards (replica role), as a restore would.
async fn seed(pool: &PgPool, company: &str, months_ago: i32) -> Uuid {
    let id = Uuid::now_v7();
    let (creator, approver) = if company == COMPANY {
        (OWNER, MATE)
    } else {
        (FOREIGN, OWNER)
    };
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO payroll_run (id,created_by,company_id,period,status,preparers,approved_by,
                                  approved_at,locked_by,locked_at)
         VALUES ($1,$2,$3::uuid,to_char(date_trunc('month', now()) - make_interval(months => $5),'YYYY-MM'),
                 'locked',ARRAY[$2]::uuid[],$4,now(),$4,now())",
    )
    .bind(id)
    .bind(creator)
    .bind(company)
    .bind(approver)
    .bind(months_ago)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO payroll_run_line (id,created_by,company_id,run_id,person_id,revision,workings_enc)
         VALUES (gen_random_uuid(),$1,$2::uuid,$3,$1,1,decode('00','hex'))",
    )
    .bind(creator)
    .bind(company)
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO payroll_run_input (id,created_by,company_id,run_id,person_id,name,value)
         VALUES (gen_random_uuid(),$1,$2::uuid,$3,$1,'sales',5)",
    )
    .bind(creator)
    .bind(company)
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO payroll_export (id,created_by,company_id,run_id,format,row_count,created_at)
         VALUES (gen_random_uuid(),$1,$2::uuid,$3,'provider_csv',1,
                 date_trunc('month', now()) - make_interval(months => $4))",
    )
    .bind(creator)
    .bind(company)
    .bind(id)
    .bind(months_ago)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn totals(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM payroll_run),(SELECT count(*) FROM payroll_run_line),
                (SELECT count(*) FROM payroll_run_input),(SELECT count(*) FROM payroll_export)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn input(kind: Erasable, count: Option<i64>, reason: &str) -> PurgeInput {
    PurgeInput {
        data_type: kind,
        confirm_count: count,
        reason: reason.into(),
    }
}

/// Three old runs and one new one for the company, one old run for another company.
async fn mixed(pool: &PgPool) -> (Uuid, Uuid) {
    foreign_company(pool).await;
    seed(pool, COMPANY, 40).await;
    seed(pool, COMPANY, 36).await;
    seed(pool, COMPANY, 30).await;
    let newest = seed(pool, COMPANY, 1).await;
    let foreign = seed(pool, OTHER, 40).await;
    (newest, foreign)
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_preview_writes_nothing_and_counts_only_old_runs(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = (event_audit_counts(&pool).await, totals(&pool).await);
    let page = crate::screens::screen(&boss, "retention").await.unwrap();
    assert!(page.blocks.iter().any(|b|matches!(b,backbone_core::screens::Block::Form{action:"retention_purge",fields,..} if fields.iter().any(|f| f.name=="confirm_count" && f.kind==backbone_core::screens::FieldKind::Text(String::new())))));
    let out = purge(&boss, input(Erasable::PayrollRuns, None, ""))
        .await
        .unwrap();
    assert_eq!((out.records, out.erased), (3, false));
    assert_eq!(out.cut_off.len(), 10);
    assert_eq!(
        (event_audit_counts(&pool).await, totals(&pool).await),
        before
    );
    let erasures: i64 = sqlx::query_scalar("SELECT count(*) FROM payroll_retention_erasure")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(erasures, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_wrong_count_is_refused_and_nothing_changes(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = (event_audit_counts(&pool).await, totals(&pool).await);
    for wrong in [0, 2, 4, 5] {
        assert_eq!(
            run::<Purge>(
                &boss,
                input(Erasable::PayrollRuns, Some(wrong), "Past the period")
            )
            .await,
            Err(ActionError::Confirmation)
        );
    }
    assert_eq!(
        run::<Purge>(&boss, input(Erasable::PayrollRuns, None, "Past the period")).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        (event_audit_counts(&pool).await, totals(&pool).await),
        before
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn nothing_is_erased_until_a_period_is_in_force(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = (event_audit_counts(&pool).await, totals(&pool).await);
    // No rule row at all, then a saved period that is not in force.
    for saved in [false, true] {
        if saved {
            period(&pool, DataType::PayrollRuns, 730, false).await;
            period(&pool, DataType::PayrollExports, 365, false).await;
        }
        let before = if saved {
            (event_audit_counts(&pool).await, totals(&pool).await)
        } else {
            before
        };
        for kind in Erasable::ALL {
            assert_eq!(
                run::<Purge>(&boss, input(kind, Some(3), "Past the period")).await,
                Err(ActionError::Conflict)
            );
            assert_eq!(
                purge(&boss, input(kind, None, "")).await,
                Err(ActionError::Conflict)
            );
        }
        assert_eq!(
            (event_audit_counts(&pool).await, totals(&pool).await),
            before
        );
    }
    let status = status(&boss).await.unwrap();
    assert!(
        status
            .iter()
            .all(|s| s.days.is_none() && s.records.is_none())
    );
    assert_eq!(status[0].suggested_days, Some(2192));
    assert_eq!(status[1].suggested_days, Some(365));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn in_force_but_nothing_old_enough_erases_zero(pool: PgPool) {
    setup(&pool).await;
    seed(&pool, COMPANY, 1).await;
    seed(&pool, COMPANY, 12).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = totals(&pool).await;
    let out = run::<Purge>(
        &boss,
        input(Erasable::PayrollRuns, Some(0), "Yearly tidy-up"),
    )
    .await
    .unwrap();
    assert_eq!((out.records, out.erased), (0, true));
    assert_eq!(totals(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn erases_only_old_runs_with_their_lines_inputs_and_exports(pool: PgPool) {
    setup(&pool).await;
    let (newest, foreign) = mixed(&pool).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let (events, audits) = event_audit_counts(&pool).await;
    let out = run::<Purge>(
        &boss,
        input(Erasable::PayrollRuns, Some(3), "  Past six years  "),
    )
    .await
    .unwrap();
    assert_eq!((out.records, out.erased), (3, true));
    // The newest run and the other company's run stay whole, with their children.
    assert_eq!(totals(&pool).await, (2, 2, 2, 2));
    for run_id in [newest, foreign] {
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM payroll_run WHERE id=$1")
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kept, 1);
    }
    // One event and one audit entry, pointing at the record that holds the reason.
    assert_eq!(event_audit_counts(&pool).await, (events + 1, audits + 1));
    let (kind, subject): (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kind, "payroll.retention_purged");
    let (data_type, count, reason, id): (String, i32, String, Uuid) =
        sqlx::query_as("SELECT data_type,record_count,reason,id FROM payroll_retention_erasure")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (data_type.as_str(), count, reason.as_str(), id),
        ("payroll_runs", 3, "Past six years", subject)
    );
    // A second press finds nothing more.
    assert_eq!(
        run::<Purge>(&boss, input(Erasable::PayrollRuns, Some(3), "Again")).await,
        Err(ActionError::Confirmation)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn exports_are_erased_by_their_created_date_and_runs_stay(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    // Runs are not in force at all: only export records may go.
    period(&pool, DataType::PayrollExports, 365, true).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let out = purge(&boss, input(Erasable::PayrollExports, None, ""))
        .await
        .unwrap();
    assert_eq!(out.records, 3);
    let done = run::<Purge>(
        &boss,
        input(Erasable::PayrollExports, Some(3), "Older than a year"),
    )
    .await
    .unwrap();
    assert_eq!(done.records, 3);
    assert_eq!(totals(&pool).await, (5, 5, 5, 2));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_reason_that_is_too_short_or_too_long_is_refused(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let before = (event_audit_counts(&pool).await, totals(&pool).await);
    for reason in ["", "  ab  ", &"x".repeat(501), "two\nlines"] {
        assert_eq!(
            run::<Purge>(&boss, input(Erasable::PayrollRuns, Some(3), reason)).await,
            Err(ActionError::Invalid),
            "{reason:?}"
        );
    }
    assert_eq!(
        (event_audit_counts(&pool).await, totals(&pool).await),
        before
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn only_admin_settings_at_all_scope_may_erase_and_the_plugin_must_be_on(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    // MATE approves pay; OUTSIDER is staff; payroll.setup alone is not enough.
    grant(&pool, MATE, "payroll.run", "all").await;
    grant(&pool, OUTSIDER, "admin.settings", "team").await;
    let before = (event_audit_counts(&pool).await, totals(&pool).await);
    for hash in [&MATE_HASH, &OUTSIDER_HASH] {
        let who = ctx(&pool, hash);
        assert_eq!(
            run::<Purge>(
                &who,
                input(Erasable::PayrollRuns, Some(3), "Past the period")
            )
            .await,
            Err(ActionError::Denied)
        );
        assert_eq!(
            purge(&who, input(Erasable::PayrollRuns, None, "")).await,
            Err(ActionError::Denied)
        );
        assert_eq!(status(&who).await, Err(ActionError::Denied));
    }
    revoke(&pool, OWNER, "admin.settings").await;
    let boss = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        run::<Purge>(
            &boss,
            input(Erasable::PayrollRuns, Some(3), "Past the period")
        )
        .await,
        Err(ActionError::Denied)
    );
    grant(&pool, OWNER, "admin.settings", "all").await;
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='payroll'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Purge>(
            &boss,
            input(Erasable::PayrollRuns, Some(3), "Past the period")
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        purge(&boss, input(Erasable::PayrollRuns, None, "")).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        (event_audit_counts(&pool).await, totals(&pool).await),
        before
    );
}

/// Run `sql` as the app role with the company bound, as an action would; true when it ran.
async fn app_sql(app: &PgPool, company: &str, sql: &str) -> Result<u64, String> {
    let mut tx = app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.company', $1, true)")
        .bind(company)
        .execute(&mut *tx)
        .await
        .unwrap();
    let result = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *tx)
        .await;
    match result {
        Ok(done) => {
            tx.commit().await.unwrap();
            Ok(done.rows_affected())
        }
        Err(error) => Err(error.to_string()),
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn raw_deletes_by_the_app_role_are_refused_until_a_period_is_in_force(pool: PgPool) {
    setup(&pool).await;
    let (newest, _) = mixed(&pool).await;
    let app = as_app(&pool).await;
    let old: Uuid = sqlx::query_scalar(
        "SELECT id FROM payroll_run WHERE company_id=$1::uuid ORDER BY period LIMIT 1",
    )
    .bind(COMPANY)
    .fetch_one(&pool)
    .await
    .unwrap();
    let attempts = |id: Uuid| {
        [
            format!("DELETE FROM payroll_run WHERE id='{id}'"),
            format!("DELETE FROM payroll_run_line WHERE run_id='{id}'"),
            format!("DELETE FROM payroll_run_input WHERE run_id='{id}'"),
            format!("DELETE FROM payroll_export WHERE run_id='{id}'"),
            "DELETE FROM payroll_run".to_owned(),
            "DELETE FROM payroll_export".to_owned(),
        ]
    };
    let before = totals(&pool).await;
    // No rule row, then saved but out of force: every delete is refused by the database.
    for saved in [false, true] {
        if saved {
            period(&pool, DataType::PayrollRuns, 730, false).await;
            period(&pool, DataType::PayrollExports, 365, false).await;
        }
        for (n, sql) in attempts(old).into_iter().enumerate() {
            let error = app_sql(&app, COMPANY, &sql).await.unwrap_err();
            // The run's own trigger names the missing period; the others say what may go.
            let wanted = if n == 0 || n == 4 {
                "not in force"
            } else {
                "removed only"
            };
            assert!(error.contains(wanted), "{sql}: {error}");
        }
        assert_eq!(totals(&pool).await, before);
    }
    // Updates stay refused whatever the period.
    assert!(
        app_sql(
            &app,
            COMPANY,
            &format!("UPDATE payroll_export SET row_count=9 WHERE run_id='{old}'")
        )
        .await
        .is_err()
    );

    // In force: the new run and a run of another company cannot be deleted, an old one can.
    period(&pool, DataType::PayrollRuns, 730, true).await;
    period(&pool, DataType::PayrollExports, 365, true).await;
    let error = app_sql(
        &app,
        COMPANY,
        &format!("DELETE FROM payroll_run WHERE id='{newest}'"),
    )
    .await
    .unwrap_err();
    assert!(error.contains("not older"), "{error}");
    for table in ["payroll_run_line", "payroll_run_input"] {
        let error = app_sql(
            &app,
            COMPANY,
            &format!("DELETE FROM {table} WHERE run_id='{newest}'"),
        )
        .await
        .unwrap_err();
        assert!(error.contains("removed only"), "{error}");
    }
    assert_eq!(
        app_sql(
            &app,
            OTHER,
            &format!("DELETE FROM payroll_run WHERE id='{old}'")
        )
        .await,
        Ok(0)
    );
    assert_eq!(totals(&pool).await, before);
    // A bulk delete stops at the first run that is too new, and nothing is removed.
    assert!(
        app_sql(&app, COMPANY, "DELETE FROM payroll_run_line")
            .await
            .is_err()
    );
    for table in ["payroll_export", "payroll_run_line", "payroll_run_input"] {
        assert_eq!(
            app_sql(
                &app,
                COMPANY,
                &format!("DELETE FROM {table} WHERE run_id='{old}'")
            )
            .await,
            Ok(1)
        );
    }
    assert_eq!(
        app_sql(
            &app,
            COMPANY,
            &format!("DELETE FROM payroll_run WHERE id='{old}'")
        )
        .await,
        Ok(1)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_action_works_with_only_the_apps_grants(pool: PgPool) {
    setup(&pool).await;
    mixed(&pool).await;
    period(&pool, DataType::PayrollRuns, 730, true).await;
    let app = as_app(&pool).await;
    let boss = ctx(&app, &OWNER_HASH);
    let out = run::<Purge>(
        &boss,
        input(Erasable::PayrollRuns, Some(3), "Past the period"),
    )
    .await
    .unwrap();
    assert_eq!(out.records, 3);
    assert_eq!(totals(&pool).await, (2, 2, 2, 2));
}
