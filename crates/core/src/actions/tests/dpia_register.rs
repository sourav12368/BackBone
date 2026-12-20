use super::*;
use crate::actions::dpia::{self, DpiaFields, ReviseInput};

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

async fn activity(pool: &PgPool, company_scope: Option<Uuid>) {
    sqlx::query(
        "INSERT INTO processing_activity (
            id,created_by,company_id,data_type,name,purpose,lawful_basis,
            data_subject_categories,personal_data_categories,recipient_categories,
            retention_criteria,security_measures
         ) SELECT gen_random_uuid(),$1,COALESCE($2,id),$3,'Staff monitoring','Monitor access',
            'contract',ARRAY['employees'],ARRAY['logins'],ARRAY['admins'],'1 year','Restricted'
           FROM company ORDER BY created_at LIMIT 1",
    )
    .bind(ACTOR)
    .bind(company_scope)
    .bind(if company_scope.is_some() {
        "other_activity"
    } else {
        "staff_monitoring"
    })
    .execute(pool)
    .await
    .unwrap();
}

fn fields() -> DpiaFields {
    DpiaFields {
        activity_data_type: "staff_monitoring".to_owned(),
        title: "Staff access monitoring".to_owned(),
        triggers_considered: vec![
            "systematic monitoring".to_owned(),
            "special category data".to_owned(),
        ],
        triggers_present: vec!["systematic monitoring".to_owned()],
        screening_outcome: "dpia_required".to_owned(),
        screening_rationale: "Logins of all staff are monitored continuously.".to_owned(),
        purpose: Some("Detect account misuse.".to_owned()),
        necessity_proportionality: Some("Only login times are kept.".to_owned()),
        data_flows: Some("Login events flow to the audit log and an admin report.".to_owned()),
        risks_to_individuals: Some("Staff may feel watched.".to_owned()),
        mitigations: Some("Short retention and published policy.".to_owned()),
        residual_risk: Some("low".to_owned()),
        dpo_consulted: true,
        dpo_advice: Some("Proceed with a published policy.".to_owned()),
        decision: "proceed".to_owned(),
        decision_rationale: Some("Residual risk is low.".to_owned()),
        approve: true,
        owner_id: ACTOR,
        review_due_on: "2027-06-30".to_owned(),
        status: "decided".to_owned(),
    }
}

async fn tally(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM dpia_record),(SELECT count(*) FROM dpia_record_revision),
                (SELECT count(*) FROM event WHERE kind LIKE 'dpia.%'),
                (SELECT count(*) FROM audit_entry WHERE action LIKE 'core.dpia_%')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn dpia_lifecycle_history_and_export(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    activity(&pool, None).await;
    let mut screening = fields();
    screening.screening_outcome = "dpia_required".to_owned();
    screening.purpose = None;
    screening.necessity_proportionality = None;
    screening.data_flows = None;
    screening.risks_to_individuals = None;
    screening.mitigations = None;
    screening.residual_risk = None;
    screening.dpo_consulted = false;
    screening.dpo_advice = None;
    screening.decision = "pending".to_owned();
    screening.decision_rationale = None;
    screening.approve = false;
    screening.status = "screening".to_owned();
    let id = dpia::record(&ctx, screening).await.unwrap();
    assert_eq!(tally(&pool).await, (1, 1, 1, 1));

    dpia::revise(
        &ctx,
        ReviseInput {
            id: id.parse().unwrap(),
            fields: fields(),
        },
    )
    .await
    .unwrap();
    let rec = &dpia::list(&ctx).await.unwrap()[0];
    assert_eq!(rec.activity_data_type, "staff_monitoring");
    assert_eq!(rec.decision, "proceed");
    assert_eq!(rec.approved_by.as_deref(), Some(ACTOR.to_string().as_str()));
    assert!(rec.approved_at.is_some());
    assert_eq!(tally(&pool).await, (1, 2, 2, 2));
    let history = dpia::history(&ctx, id.parse().unwrap()).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(history[1].snapshot.contains("\"pending\""));

    // Revising without approving clears the approval; history keeps it.
    let mut again = fields();
    again.approve = false;
    again.status = "in_assessment".to_owned();
    dpia::revise(
        &ctx,
        ReviseInput {
            id: id.parse().unwrap(),
            fields: again,
        },
    )
    .await
    .unwrap();
    assert!(dpia::list(&ctx).await.unwrap()[0].approved_at.is_none());

    let csv = dpia::export_csv(&ctx).await.unwrap();
    assert!(csv.contains("Staff access monitoring") && csv.contains("staff_monitoring"));
    let exports: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.dpia_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exports, 1);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn dpia_requires_all_scope_and_is_company_scoped(pool: PgPool) {
    let ctx = fixture(&pool).await;
    activity(&pool, None).await;
    assert_eq!(dpia::record(&ctx, fields()).await, Err(ActionError::Denied));
    assert!(matches!(dpia::list(&ctx).await, Err(ActionError::Denied)));
    grant_settings(&pool, "team").await;
    assert_eq!(dpia::record(&ctx, fields()).await, Err(ActionError::Denied));
    assert!(matches!(
        dpia::export_csv(&ctx).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(tally(&pool).await, (0, 0, 0, 0));

    sqlx::query("DELETE FROM role_grant")
        .execute(&pool)
        .await
        .unwrap();
    grant_settings(&pool, "all").await;
    let id: Uuid = dpia::record(&ctx, fields()).await.unwrap().parse().unwrap();
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert!(matches!(
        dpia::history(&outsider, id).await,
        Err(ActionError::Denied)
    ));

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
        "INSERT INTO processing_activity (id,created_by,company_id,data_type,name,purpose,
            lawful_basis,data_subject_categories,personal_data_categories,recipient_categories,
            retention_criteria,security_measures)
         VALUES (gen_random_uuid(),$1,$2,'other_activity','Other','p','contract',ARRAY['a'],
            ARRAY['b'],ARRAY['c'],'r','s')",
    )
    .bind(ACTOR)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    // Linking to another company's activity is refused as an unknown activity.
    let mut foreign = fields();
    foreign.activity_data_type = "other_activity".to_owned();
    assert_eq!(dpia::record(&ctx, foreign).await, Err(ActionError::Invalid));
    let mut missing = fields();
    missing.activity_data_type = "no_such_activity".to_owned();
    assert_eq!(dpia::record(&ctx, missing).await, Err(ActionError::Invalid));
    // Another company's record is invisible and cannot be revised.
    let foreign_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO dpia_record (id,created_by,company_id,activity_id,title,triggers_considered,
            triggers_present,screening_outcome,screening_rationale,decision,owner_id,review_due_on,status)
         SELECT $1,$2,$3,id,'Foreign',ARRAY['t'],ARRAY[]::text[],'not_required','r','pending',$2,
            current_date,'screening' FROM processing_activity WHERE data_type='other_activity'",
    )
    .bind(foreign_id)
    .bind(ACTOR)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(dpia::list(&ctx).await.unwrap().len(), 1);
    assert_eq!(
        dpia::history(&ctx, foreign_id).await.err(),
        Some(ActionError::NotFound)
    );
    assert_eq!(
        dpia::revise(
            &ctx,
            ReviseInput {
                id: foreign_id,
                fields: fields()
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn dpia_validation_refuses_identifiers_and_inconsistent_records(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    activity(&pool, None).await;
    type Change = Box<dyn Fn(&mut DpiaFields)>;
    let cases: Vec<(&str, Change)> = vec![
        (
            "email in risks",
            Box::new(|f| f.risks_to_individuals = Some("jo@example.com is at risk".into())),
        ),
        (
            "phone in data flows",
            Box::new(|f| f.data_flows = Some("call 07700 900123".into())),
        ),
        (
            "identifier in trigger",
            Box::new(|f| f.triggers_present = vec!["jo@example.com".into()]),
        ),
        (
            "present trigger not considered",
            Box::new(|f| f.triggers_present = vec!["profiling".into()]),
        ),
        (
            "triggers present but not required",
            Box::new(|f| {
                f.screening_outcome = "not_required".into();
            }),
        ),
        (
            "decision without assessment",
            Box::new(|f| f.mitigations = None),
        ),
        (
            "decision without rationale",
            Box::new(|f| f.decision_rationale = None),
        ),
        (
            "high residual risk cannot proceed",
            Box::new(|f| f.residual_risk = Some("high".into())),
        ),
        (
            "approval while pending",
            Box::new(|f| f.decision = "pending".into()),
        ),
        (
            "dpo advice without consultation",
            Box::new(|f| f.dpo_consulted = false),
        ),
        (
            "bad review date",
            Box::new(|f| f.review_due_on = "30/06/2027".into()),
        ),
        (
            "impossible review date",
            Box::new(|f| f.review_due_on = "2027-02-30".into()),
        ),
        ("unknown owner", Box::new(|f| f.owner_id = Uuid::now_v7())),
        (
            "assessment on a not-required screening",
            Box::new(|f| {
                f.triggers_present = vec![];
                f.screening_outcome = "not_required".into();
            }),
        ),
    ];
    for (name, change) in cases {
        let mut input = fields();
        change(&mut input);
        assert_eq!(
            dpia::record(&ctx, input).await,
            Err(ActionError::Invalid),
            "{name}"
        );
    }
    assert_eq!(tally(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn dpia_revisions_cannot_be_rewritten(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    activity(&pool, None).await;
    dpia::record(&ctx, fields()).await.unwrap();
    for statement in [
        "UPDATE dpia_record_revision SET snapshot='{}'::jsonb",
        "DELETE FROM dpia_record_revision",
        "TRUNCATE dpia_record_revision",
        "DELETE FROM dpia_record",
    ] {
        assert!(
            sqlx::query(statement).execute(&pool).await.is_err(),
            "{statement}"
        );
    }
    assert_eq!(tally(&pool).await, (1, 1, 1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_deployed_app_role_can_run_the_dpia_register_but_not_rewrite_it(pool: PgPool) {
    let base = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    activity(&pool, None).await;
    let app = super::breach_register::app_pool(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: base.session_hash,
    };
    let id: Uuid = dpia::record(&ctx, fields()).await.unwrap().parse().unwrap();
    let mut again = fields();
    again.approve = false;
    dpia::revise(&ctx, ReviseInput { id, fields: again })
        .await
        .unwrap();
    assert_eq!(dpia::list(&ctx).await.unwrap().len(), 1);
    assert_eq!(dpia::history(&ctx, id).await.unwrap().len(), 2);
    assert!(
        dpia::export_csv(&ctx)
            .await
            .unwrap()
            .contains("Staff access monitoring")
    );
    for statement in [
        "UPDATE dpia_record_revision SET snapshot='{}'::jsonb",
        "DELETE FROM dpia_record_revision",
        "TRUNCATE dpia_record_revision",
        "DELETE FROM dpia_record",
        "UPDATE dpia_record SET company_id=company_id",
    ] {
        assert!(
            sqlx::query(statement).execute(&app).await.is_err(),
            "{statement}"
        );
    }
    assert_eq!(tally(&pool).await, (1, 2, 2, 3));
}
