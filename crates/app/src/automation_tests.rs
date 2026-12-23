//! Automation and Projects working together through the real call (decisions 0041 and 0042),
//! and the automation screens and forms: the one place both plugins are linked.
use crate::plugins::{migrate_all, register_calls};
use backbone::automation::{act, screen};
use backbone_core::actions::deliveries::{self, ClaimInput, FanOutInput};
use backbone_core::actions::{ActionError, Ctx, run_consumer};
use backbone_core::screens::Block;
use backbone_plugin_automation::actions::consume::{ConsumeInput, RunForEvent};
use sqlx::PgPool;
use uuid::Uuid;

static OWNER_HASH: [u8; 32] = [0x11; 32];
const OWNER: &str = "00000000-0000-0000-0000-000000000011";
const PROJECT: &str = "00000000-0000-0000-0000-0000000000c1";

async fn setup(pool: &PgPool) {
    migrate_all(pool).await.unwrap();
    register_calls().unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status)
        VALUES ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','automation',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','automation.view','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','automation.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','projects.edit','all');
        INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000c1','00000000-0000-0000-0000-000000000011',
                '00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Home');
        INSERT INTO projects_member (id,created_by,project_id,person_id)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000c1','00000000-0000-0000-0000-000000000011');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

fn ctx(pool: &PgPool) -> Ctx<'_> {
    Ctx {
        pool,
        session_hash: &OWNER_HASH,
    }
}

fn form(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

async fn overdue_event(pool: &PgPool) {
    event(pool, "task.overdue", Uuid::now_v7()).await;
}

async fn event(pool: &PgPool, kind: &str, subject: Uuid) {
    sqlx::query("INSERT INTO event (id, created_by, company_id, kind, subject) VALUES ($1,$2::uuid,'00000000-0000-0000-0000-0000000000a1',$3,$4)")
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(kind)
        .bind(subject)
        .execute(pool)
        .await
        .unwrap();
    let company = "00000000-0000-0000-0000-0000000000a1".parse().unwrap();
    deliveries::fan_out(
        pool,
        FanOutInput {
            company_id: company,
            limit: None,
        },
    )
    .await
    .unwrap();
    let claimed = deliveries::claim(
        pool,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["automation".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    for d in claimed {
        run_consumer::<RunForEvent>(pool, &d.lease(), ConsumeInput)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn a_rule_added_from_a_form_creates_a_real_task_and_shows_in_the_history(pool: PgPool) {
    setup(&pool).await;
    let c = ctx(&pool);
    // The form page offers the starting rules and the person's projects.
    let page = screen(&c, "new").await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "rule_from_template",
            ..
        }
    )));
    // Unknown fields and a missing project are refused without writing.
    assert_eq!(
        act(
            &c,
            "rule_from_template",
            &form(&[
                ("template", "chase_overdue_task"),
                ("name", "x"),
                ("project", PROJECT),
                ("extra", "1")
            ])
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        act(
            &c,
            "rule_from_template",
            &form(&[
                ("template", "chase_overdue_task"),
                ("name", "x"),
                ("project", "")
            ])
        )
        .await,
        Err(ActionError::Invalid)
    );
    let id = act(
        &c,
        "rule_from_template",
        &form(&[
            ("template", "chase_overdue_task"),
            ("name", "Chase late work"),
            ("project", PROJECT),
            ("enabled", "on"),
        ]),
    )
    .await
    .unwrap();
    assert!(id.parse::<Uuid>().is_ok());
    overdue_event(&pool).await;
    // The real Projects call made one task for the person who saved the rule.
    let tasks: Vec<(String, String)> =
        sqlx::query_as("SELECT title, assignee_id::text FROM projects_task")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        tasks,
        [("Chase an overdue task".to_string(), OWNER.to_string())]
    );
    let history = screen(&c, "history").await.unwrap();
    assert!(matches!(&history.blocks[1], Block::Table { rows, .. } if rows.len() == 1));
    // Switching it off from its page stops it for the next event, and the page says so.
    let says = |page: &backbone_core::screens::Screen| {
        page.blocks.iter().find_map(|b| match b {
            Block::Text(key) if key.starts_with("automation-rule-is-") => Some(*key),
            _ => None,
        })
    };
    let rule_id: Uuid = id.parse().unwrap();
    let on = screen(&c, &format!("rule/{rule_id}")).await.unwrap();
    assert_eq!(says(&on), Some("automation-rule-is-on"));
    act(&c, "rule_switch", &form(&[("id", &id)])).await.unwrap();
    let off = screen(&c, &format!("rule/{rule_id}")).await.unwrap();
    assert_eq!(says(&off), Some("automation-rule-is-off"));
    overdue_event(&pool).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects_task")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrations = false)]
async fn a_rule_whose_project_the_owner_left_goes_to_the_dead_letter_page(pool: PgPool) {
    setup(&pool).await;
    let c = ctx(&pool);
    act(
        &c,
        "rule_from_template",
        &form(&[
            ("template", "chase_overdue_task"),
            ("name", "Chase"),
            ("project", PROJECT),
            ("enabled", "on"),
        ]),
    )
    .await
    .unwrap();
    // The owner stops working on the project, so the real call refuses.
    sqlx::query("DELETE FROM projects_member")
        .execute(&pool)
        .await
        .unwrap();
    overdue_event(&pool).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects_task")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let dead = screen(&c, "dead").await.unwrap();
    let Block::Table { rows, .. } = &dead.blocks[2] else {
        panic!("table")
    };
    assert_eq!(rows.len(), 1);
    let id: String = sqlx::query_scalar("SELECT id::text FROM automation_dead_letter")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(screen(&c, &format!("dead/{id}")).await.is_ok());
    act(&c, "dead_dismiss", &form(&[("id", &id)]))
        .await
        .unwrap();
    let dead = screen(&c, "dead").await.unwrap();
    assert!(matches!(&dead.blocks[2], Block::Table { rows, .. } if rows.is_empty()));
    assert_eq!(
        screen(&c, "nonsense").await.err(),
        Some(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = false)]
async fn the_editor_builds_changes_and_refuses_half_filled_rows(pool: PgPool) {
    setup(&pool).await;
    let c = ctx(&pool);
    let page = screen(&c, "build").await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "rule_edit",
            ..
        }
    )));
    let base = [
        ("name", "Late work"),
        ("trigger", "event:task.overdue"),
        ("c1_field", "weekday"),
        ("c1_op", "at_most"),
        ("c1_value", "7"),
        ("s1_project", PROJECT),
        ("s1_title", "Chase it"),
        ("s1_days", "2"),
        ("enabled", "on"),
    ];
    // A condition with a field but no number, a step with no title and an unknown
    // trigger are refused without writing.
    for bad in [
        vec![("c2_field", "hour")],
        vec![("s2_project", PROJECT)],
        vec![("trigger", "event:nonsense.kind")],
        vec![("c1_value", "9")],
        vec![("extra", "1")],
    ] {
        let mut fields = base.to_vec();
        for (k, v) in bad {
            fields.retain(|(key, _)| *key != k);
            fields.push((k, v));
        }
        assert!(
            act(&c, "rule_edit", &form(&fields)).await.is_err(),
            "{fields:?}"
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM automation_rule")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    // The good form saves, runs, and opens again with its values filled in.
    let id = act(&c, "rule_edit", &form(&base)).await.unwrap();
    overdue_event(&pool).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects_task WHERE title='Chase it'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    let again = screen(&c, &format!("edit/{id}")).await.unwrap();
    let Some(Block::Form { fields, .. }) = again
        .blocks
        .iter()
        .find(|b| matches!(b, Block::Form { .. }))
    else {
        panic!("form")
    };
    assert!(fields.iter().any(|f| f.name == "s1_title"
        && matches!(&f.kind, backbone_core::screens::FieldKind::Text(t) if t == "Chase it")));
    // Editing with the id changes the one rule and keeps its history.
    let mut changed = base.to_vec();
    changed.push(("id", &id));
    changed.retain(|(k, v)| !(*k == "s1_title" && *v == "Chase it"));
    changed.push(("s1_title", "Chase again"));
    let original = Uuid::from_u128(0x12);
    sqlx::query("UPDATE automation_rule SET steps=jsonb_set(steps,'{0,assignee}',to_jsonb($1::uuid)) WHERE id=$2")
        .bind(original).bind(id.parse::<Uuid>().unwrap()).execute(&pool).await.unwrap();
    act(&c, "rule_edit", &form(&changed)).await.unwrap();
    let assignee: String =
        sqlx::query_scalar("SELECT steps #>> '{0,assignee}' FROM automation_rule")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(assignee, original.to_string());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM automation_rule")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM automation_run")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrations = false)]
async fn the_editor_builds_a_lead_step_that_moves_the_real_leads_follow_up(pool: PgPool) {
    setup(&pool).await;
    sqlx::raw_sql(
        r#"
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','leads',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','leads.edit','all'),
               (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','leads.view','all');
        INSERT INTO leads_pipeline (id,created_by,company_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000d1','00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','P');
        INSERT INTO leads_stage (id,created_by,pipeline_id,name,kind,position)
        VALUES ('00000000-0000-0000-0000-0000000000d2','00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000d1','New','open',1);
        INSERT INTO leads_lead (id,created_by,company_id,pipeline_id,stage_id,owner_id,name,email,email_norm,status,next_follow_up_on)
        VALUES ('00000000-0000-0000-0000-0000000000e1','00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1',
                '00000000-0000-0000-0000-0000000000d1','00000000-0000-0000-0000-0000000000d2','00000000-0000-0000-0000-000000000011','Ann','ann@example.invalid','ann@example.invalid','open',current_date);
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool);
    let base = [
        ("name", "Follow up new leads"),
        ("trigger", "event:lead.created"),
        ("c1_field", "lead_stage"),
        ("c1_op", "is"),
        ("c1_value", "0"),
        ("s1_kind", "lead_follow_up"),
        ("s1_days", "3"),
        ("enabled", "on"),
    ];
    // A lead step needs a lead event, takes only days, and the kind must be a known one.
    for bad in [
        vec![("trigger", "event:task.overdue")],
        vec![("trigger", "schedule:daily")],
        vec![("s1_title", "No title here")],
        vec![("s1_project", PROJECT)],
        vec![("s1_kind", "other")],
        vec![("s1_days", "")],
        vec![("c1_value", "3")],
        vec![("c1_op", "at_least")],
    ] {
        let mut fields = base.to_vec();
        for (k, v) in bad {
            fields.retain(|(key, _)| *key != k);
            fields.push((k, v));
        }
        assert!(
            act(&c, "rule_edit", &form(&fields)).await.is_err(),
            "{fields:?}"
        );
    }
    let id = act(&c, "rule_edit", &form(&base)).await.unwrap();
    event(
        &pool,
        "lead.created",
        "00000000-0000-0000-0000-0000000000e1".parse().unwrap(),
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM leads_lead WHERE next_follow_up_on = current_date + 3"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
    // The form opens again with the step as saved, so a save cannot lose it.
    let again = screen(&c, &format!("edit/{id}")).await.unwrap();
    let Some(Block::Form { fields, .. }) = again
        .blocks
        .iter()
        .find(|b| matches!(b, Block::Form { .. }))
    else {
        panic!("form")
    };
    assert!(fields.iter().any(|f| f.name == "s1_kind"
        && matches!(&f.kind, backbone_core::screens::FieldKind::Choice { value, .. } if value == "lead_follow_up")));
}

#[sqlx::test(migrations = false)]
async fn the_editor_builds_an_invoice_reminder_rule_with_an_amount_condition(pool: PgPool) {
    setup(&pool).await;
    sqlx::raw_sql(
        r#"
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','finance',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','finance.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','finance.view','all');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool);
    let base = [
        ("name", "Chase late invoices"),
        ("trigger", "event:invoice.overdue"),
        ("c1_field", "invoice_owing"),
        ("c1_op", "at_least"),
        ("c1_value", "5000"),
        ("s1_kind", "invoice_reminder"),
        ("enabled", "on"),
    ];
    // It needs an invoice event, takes no title, project or days, and no negative amount.
    for bad in [
        vec![("trigger", "event:payment.received")],
        vec![("trigger", "event:lead.created")],
        vec![("trigger", "schedule:daily")],
        vec![("s1_days", "3")],
        vec![("s1_title", "No")],
        vec![("c1_value", "-5")],
    ] {
        let mut fields = base.to_vec();
        for (k, v) in bad {
            fields.retain(|(key, _)| *key != k);
            fields.push((k, v));
        }
        assert!(
            act(&c, "rule_edit", &form(&fields)).await.is_err(),
            "{fields:?}"
        );
    }
    let id = act(&c, "rule_edit", &form(&base)).await.unwrap();
    let again = screen(&c, &format!("edit/{id}")).await.unwrap();
    let Some(Block::Form { fields, .. }) = again
        .blocks
        .iter()
        .find(|b| matches!(b, Block::Form { .. }))
    else {
        panic!("form")
    };
    assert!(fields.iter().any(|f| f.name == "s1_kind"
        && matches!(&f.kind, backbone_core::screens::FieldKind::Choice { value, .. } if value == "invoice_reminder")));
    assert!(fields.iter().any(|f| f.name == "c1_field"
        && matches!(&f.kind, backbone_core::screens::FieldKind::Choice { value, .. } if value == "invoice_owing")));
}
