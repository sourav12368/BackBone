use super::super::breach::{BreachFields, FollowUp, ReviseInput};
use super::*;
use crate::actions::breach;

async fn grant_settings(pool: &PgPool, scope: &str) {
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings',$1 FROM role",
    )
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

fn fields(aware_at: &str) -> BreachFields {
    BreachFields {
        aware_at: aware_at.to_owned(),
        incident_started_at: Some("2026-12-19T22:00:00Z".to_owned()),
        incident_ended_at: None,
        title: "Payroll file sent to the wrong team".to_owned(),
        nature: vec!["confidentiality".to_owned()],
        description: "A payroll spreadsheet went to a distribution list that was too wide."
            .to_owned(),
        systems_affected: vec!["email".to_owned()],
        data_categories: vec!["pay details".to_owned(), "names".to_owned()],
        approx_data_subjects: Some(40),
        approx_records: Some(40),
        likely_consequences: "Colleagues saw pay they should not have seen.".to_owned(),
        containment: "Message recalled and recipients asked to delete it.".to_owned(),
        remediation: None,
        processing_role: "controller".to_owned(),
        controller_contact: None,
        privacy_contact: "privacy@example.invalid".to_owned(),
        risk_assessment: "risk".to_owned(),
        authority_decision: "pending".to_owned(),
        authority_rationale: None,
        authority_notified_at: None,
        authority_reference: None,
        individuals_decision: "pending".to_owned(),
        individuals_rationale: None,
        individuals_notified_at: None,
        individuals_reference: None,
        status: "open".to_owned(),
        owner_id: ACTOR,
        review_due_on: Some("2026-12-23".to_owned()),
        follow_ups: vec![FollowUp {
            action: "Restrict the distribution list".to_owned(),
            due_on: "2026-12-30".to_owned(),
            done: false,
        }],
    }
}

/// An instant relative to the database clock, in UTC (`Z`) or written at +05:30.
async fn when(pool: &PgPool, offset: &str, kolkata: bool) -> String {
    let sql = if kolkata {
        "SELECT to_char((clock_timestamp() + $1::interval) AT TIME ZONE 'Asia/Kolkata',
                        'YYYY-MM-DD\"T\"HH24:MI:SS') || '+05:30'"
    } else {
        "SELECT to_char((clock_timestamp() + $1::interval) AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')"
    };
    sqlx::query_scalar(sql)
        .bind(offset)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn tally(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM breach_incident),
                (SELECT count(*) FROM breach_incident_revision),
                (SELECT count(*) FROM event WHERE kind LIKE 'breach.%'),
                (SELECT count(*) FROM audit_entry WHERE action LIKE 'core.breach_%')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn record_revise_history_and_export(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;

    // Aware five days ago, written in a +05:30 zone: a late entry.
    let local = when(&pool, "-5 days", true).await;
    let id = breach::record(&ctx, fields(&local)).await.unwrap();
    assert_eq!(tally(&pool).await, (1, 1, 1, 1));
    let listed = breach::list(&ctx).await.unwrap();
    assert_eq!(listed.len(), 1);
    let utc_original = listed[0].aware_at.clone();
    assert!(utc_original.ends_with('Z'));
    // The window closes 72 hours after the instant, whatever zone it was written in.
    let due: String = sqlx::query_scalar(
        "SELECT to_char(($1::timestamptz + interval '72 hours') AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .bind(&local)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(listed[0].review_due_at, due);
    assert!(listed[0].late_entry, "recorded after the window closed");

    // Correct the awareness time: the original survives, the correction is an event.
    let mut corrected = fields(&when(&pool, "-4 days", false).await);
    corrected.status = "under_review".to_owned();
    corrected.authority_decision = "notify".to_owned();
    corrected.authority_rationale =
        Some("Pay data reached people with no need to see it.".to_owned());
    corrected.authority_notified_at = Some(when(&pool, "-1 hour", false).await);
    corrected.authority_reference = Some("ICO-REF-001".to_owned());
    breach::revise(
        &ctx,
        ReviseInput {
            id: id.parse().unwrap(),
            fields: corrected,
        },
    )
    .await
    .unwrap();
    let after = &breach::list(&ctx).await.unwrap()[0];
    assert_eq!(after.aware_at_original, utc_original);
    assert_ne!(after.aware_at, utc_original);
    assert_eq!(after.authority_reference.as_deref(), Some("ICO-REF-001"));
    assert_eq!(tally(&pool).await, (1, 2, 3, 2));
    let corrections: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='breach.awareness_corrected'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(corrections, 1);

    let history = breach::history(&ctx, id.parse().unwrap()).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].revision_no, 2);
    assert!(history[0].snapshot.contains("under_review"));
    assert!(history[1].snapshot.contains("\"pending\""));
    // The revision time is the server's clock, not the awareness time.
    assert_ne!(history[1].created_at, utc_original);

    let csv = breach::export_csv(&ctx).await.unwrap();
    assert!(csv.contains("Payroll file sent to the wrong team"));
    assert!(csv.contains("ICO-REF-001"));
    assert!(csv.contains("Restrict the distribution list (due 2026-12-30, open)"));
    let exports: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.breach_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exports, 1);
    // Recording a breach never queues mail or a notification.
    let outbound: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind NOT LIKE 'breach.%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(outbound, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn review_clock_flags_late_entry_only(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    // The same instant in two zones gives the same deadline, and a fresh entry is not late.
    let utc = when(&pool, "-2 hours", false).await;
    breach::record(&ctx, fields(&utc)).await.unwrap();
    let listed = breach::list(&ctx).await.unwrap();
    assert!(!listed[0].late_entry);
    assert_eq!(listed[0].aware_at, utc);
    // An awareness time in the future is refused.
    assert_eq!(
        breach::record(&ctx, fields(&when(&pool, "1 day", false).await)).await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_register_requires_all_scope_and_leaves_no_trace_when_refused(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let valid = || fields("2026-12-20T05:00:00Z");
    assert_eq!(
        breach::record(&ctx, valid()).await,
        Err(ActionError::Denied)
    );
    assert!(matches!(breach::list(&ctx).await, Err(ActionError::Denied)));
    assert!(matches!(
        breach::export_csv(&ctx).await,
        Err(ActionError::Denied)
    ));
    for scope in ["team", "own"] {
        sqlx::query("DELETE FROM role_grant")
            .execute(&pool)
            .await
            .unwrap();
        grant_settings(&pool, scope).await;
        assert_eq!(
            breach::record(&ctx, valid()).await,
            Err(ActionError::Denied)
        );
        assert!(matches!(breach::list(&ctx).await, Err(ActionError::Denied)));
    }
    assert_eq!(tally(&pool).await, (0, 0, 0, 0));

    // The same request succeeds once All scope is granted.
    sqlx::query("DELETE FROM role_grant")
        .execute(&pool)
        .await
        .unwrap();
    grant_settings(&pool, "all").await;
    let id: Uuid = breach::record(&ctx, valid())
        .await
        .unwrap()
        .parse()
        .unwrap();

    // A person without the capability is refused at the history and export boundary too.
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert!(matches!(
        breach::history(&outsider, id).await,
        Err(ActionError::Denied)
    ));
    assert!(matches!(
        breach::export_csv(&outsider).await,
        Err(ActionError::Denied)
    ));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_register_is_company_scoped(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let foreign = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO breach_incident (id,created_by,company_id,aware_at_original,aware_at,title,
            nature,description,systems_affected,data_categories,likely_consequences,containment,
            processing_role,privacy_contact,risk_assessment,authority_decision,
            individuals_decision,status,owner_id)
         VALUES ($1,$2,$3,now(),now(),'Other company breach',ARRAY['integrity'],'d',ARRAY['s'],
            ARRAY['c'],'l','c','controller','p@example.invalid','unlikely','pending','pending',
            'open',$2)",
    )
    .bind(foreign)
    .bind(ACTOR)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    assert!(breach::list(&ctx).await.unwrap().is_empty());
    assert_eq!(
        breach::history(&ctx, foreign).await.err(),
        Some(ActionError::NotFound)
    );
    assert_eq!(
        breach::revise(
            &ctx,
            ReviseInput {
                id: foreign,
                fields: fields("2026-12-20T05:00:00Z"),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    // An owner from another company is refused, too.
    let stranger: Uuid = sqlx::query_scalar(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES (gen_random_uuid(),$1,$2,'Stranger','stranger@example.invalid','active') RETURNING id",
    )
    .bind(other)
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut foreign_owner = fields("2026-12-20T05:00:00Z");
    foreign_owner.owner_id = stranger;
    assert_eq!(
        breach::record(&ctx, foreign_owner).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM breach_incident_revision")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_validation_refuses_identifiers_and_inconsistent_decisions(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    type Change = Box<dyn Fn(&mut BreachFields)>;
    let cases: Vec<(&str, Change)> = vec![
        (
            "email in narrative",
            Box::new(|f| f.description = "Sent to jo@example.com".into()),
        ),
        (
            "phone in consequences",
            Box::new(|f| f.likely_consequences = "Call 07700 900123".into()),
        ),
        (
            "identifier in category",
            Box::new(|f| f.data_categories = vec!["jo@example.com".into()]),
        ),
        (
            "identifier in follow-up",
            Box::new(|f| f.follow_ups[0].action = "Email jo@example.com".into()),
        ),
        (
            "identifier in reference",
            Box::new(|f| {
                f.authority_decision = "notify".into();
                f.authority_rationale = Some("r".into());
                f.authority_notified_at = Some("2026-12-20T06:00:00Z".into());
                f.authority_reference = Some("jo@example.com".into());
            }),
        ),
        (
            "no offset",
            Box::new(|f| f.aware_at = "2026-12-20T09:00:00".into()),
        ),
        (
            "impossible date",
            Box::new(|f| f.aware_at = "2026-02-30T09:00:00Z".into()),
        ),
        ("negative count", Box::new(|f| f.approx_records = Some(-1))),
        ("bad nature", Box::new(|f| f.nature = vec!["lost".into()])),
        (
            "decision without rationale",
            Box::new(|f| f.authority_decision = "no_notify".into()),
        ),
        (
            "notified date without decision to notify",
            Box::new(|f| f.authority_notified_at = Some("2026-12-20T06:00:00Z".into())),
        ),
        (
            "processor without controller",
            Box::new(|f| f.processing_role = "processor".into()),
        ),
        (
            "ends before it starts",
            Box::new(|f| f.incident_ended_at = Some("2026-12-19T01:00:00Z".into())),
        ),
        (
            "bad follow-up date",
            Box::new(|f| f.follow_ups[0].due_on = "30/12/2026".into()),
        ),
    ];
    for (name, change) in cases {
        let mut input = fields("2026-12-20T05:00:00Z");
        change(&mut input);
        assert_eq!(
            breach::record(&ctx, input).await,
            Err(ActionError::Invalid),
            "{name}"
        );
    }
    assert_eq!(tally(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_revisions_and_evidence_cannot_be_rewritten(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    breach::record(&ctx, fields("2026-12-20T05:00:00Z"))
        .await
        .unwrap();
    for statement in [
        "UPDATE breach_incident_revision SET snapshot='{}'::jsonb",
        "DELETE FROM breach_incident_revision",
        "TRUNCATE breach_incident_revision",
        "UPDATE breach_incident SET aware_at_original=now()",
        "UPDATE breach_incident SET recorded_at=now()",
        "DELETE FROM breach_incident",
    ] {
        assert!(
            sqlx::query(statement).execute(&pool).await.is_err(),
            "{statement}"
        );
    }
    assert_eq!(tally(&pool).await, (1, 1, 1, 1));
}

/// A pool whose connections act as the deployed `app` role, after the grants in
/// `deploy/init-app.sh` have been applied (twice, as a repeated install would).
pub(super) async fn app_pool(pool: &PgPool) -> PgPool {
    let script = include_str!("../../../../../deploy/init-app.sh");
    let grants = script
        .split_once("ALTER ROLE app PASSWORD :'app_password';")
        .and_then(|(_, rest)| rest.split_once("\nSQL\n)"))
        .map(|(grants, _)| grants)
        .unwrap();
    // The role belongs to the cluster, so parallel tests may create it at once.
    let _ = sqlx::query("CREATE ROLE app LOGIN").execute(pool).await;
    for _ in 0..2 {
        sqlx::raw_sql(grants).execute(pool).await.unwrap();
    }
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_deployed_app_role_can_run_the_breach_register_but_not_rewrite_it(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    let app = app_pool(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: ctx.session_hash,
    };

    let when_ = when(&pool, "-5 days", false).await;
    let id: Uuid = breach::record(&ctx, fields(&when_))
        .await
        .unwrap()
        .parse()
        .unwrap();
    let mut changed = fields(&when(&pool, "-4 days", false).await);
    changed.status = "under_review".to_owned();
    breach::revise(
        &ctx,
        ReviseInput {
            id,
            fields: changed,
        },
    )
    .await
    .unwrap();
    assert_eq!(breach::list(&ctx).await.unwrap().len(), 1);
    assert_eq!(breach::history(&ctx, id).await.unwrap().len(), 2);
    assert!(
        breach::export_csv(&ctx)
            .await
            .unwrap()
            .contains("Payroll file")
    );
    assert_eq!(tally(&pool).await, (1, 2, 3, 3));

    // Append-only and evidence columns stay out of the app's reach.
    for statement in [
        "UPDATE breach_incident_revision SET snapshot='{}'::jsonb",
        "DELETE FROM breach_incident_revision",
        "TRUNCATE breach_incident_revision",
        "DELETE FROM breach_incident",
        "UPDATE breach_incident SET aware_at_original=now()",
        "UPDATE breach_incident SET recorded_at=now()",
        "UPDATE breach_incident SET company_id=company_id",
    ] {
        assert!(
            sqlx::query(statement).execute(&app).await.is_err(),
            "{statement}"
        );
    }
    assert_eq!(tally(&pool).await, (1, 2, 3, 3));

    // Company scope holds for the app role too.
    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO breach_incident (id,created_by,company_id,aware_at_original,aware_at,title,
            nature,description,systems_affected,data_categories,likely_consequences,containment,
            processing_role,privacy_contact,risk_assessment,authority_decision,
            individuals_decision,status,owner_id)
         VALUES ($1,$2,$3,now(),now(),'Other',ARRAY['integrity'],'d',ARRAY['s'],ARRAY['c'],'l',
            'c','controller','p@example.invalid','unlikely','pending','pending','open',$2)",
    )
    .bind(Uuid::now_v7())
    .bind(ACTOR)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(breach::list(&ctx).await.unwrap().len(), 1);
    // The app really is the narrow role: it cannot read the audit `before` and `after` columns.
    let who: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(who, "app");
    assert!(
        sqlx::query("SELECT * FROM audit_entry")
            .execute(&app)
            .await
            .is_err()
    );
}
