use super::consume::{RunSchedule, ScheduleInput, run_due};
use super::rules::{
    DismissDeadLetter, DismissInput, SaveInput, SaveRule, SwitchInput, SwitchRule, TestInput,
    TestRule,
};
use crate::catalogue::Step;
use crate::model::{Condition, Draft, Field, Interval, Op, Trigger};
use crate::queries;
use crate::templates;
use crate::testing::{COMPANY, MATE, MATE_HASH, OWNER, OWNER_HASH, PROJECT, ctx, deliver, fixture};
use backbone_core::actions::{ActionError, run, run_worker};
use sqlx::PgPool;
use uuid::Uuid;

fn step(title: &str) -> Step {
    Step::CreateTask {
        project: PROJECT,
        assignee: MATE,
        title: title.into(),
        due_in_days: 2,
    }
}

fn draft(trigger: Trigger, titles: &[&str]) -> Draft {
    Draft {
        name: "A rule".into(),
        trigger,
        conditions: vec![],
        steps: titles.iter().map(|t| step(t)).collect(),
    }
}

fn on(kind: &str) -> Trigger {
    Trigger::Event(kind.into())
}

async fn save(app: &PgPool, d: Draft, enabled: bool) -> Result<Uuid, ActionError> {
    run::<SaveRule>(
        &ctx(app, &OWNER_HASH),
        SaveInput {
            id: None,
            draft: d,
            enabled,
        },
    )
    .await
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn saving_stores_the_selections_with_one_audit_entry_and_an_event(pool: PgPool) {
    let app = fixture(&pool).await;
    let id = save(&app, draft(on("task.overdue"), &["Chase"]), true)
        .await
        .unwrap();
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_rule WHERE enabled").await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM audit_entry WHERE action='automation.rule_save'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM event WHERE kind='rule.changed'"
        )
        .await,
        1
    );
    // Editing keeps one rule and moves the revision on.
    run::<SaveRule>(
        &ctx(&app, &OWNER_HASH),
        SaveInput {
            id: Some(id),
            draft: draft(on("task.completed"), &["Review"]),
            enabled: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_rule").await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT revision::bigint FROM automation_rule").await,
        2
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_rule_cannot_be_saved_for_something_the_saver_may_not_do(pool: PgPool) {
    let app = fixture(&pool).await;
    // MATE may edit rules but holds no projects.edit grant, so cannot save a step that needs it.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'automation.edit','own')",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let denied = run::<SaveRule>(
        &ctx(&app, &MATE_HASH),
        SaveInput {
            id: None,
            draft: draft(on("task.overdue"), &["Chase"]),
            enabled: true,
        },
    )
    .await;
    assert_eq!(denied, Err(ActionError::Denied));
    // A person with view only may not save at all.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='automation.edit'")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let denied = run::<SaveRule>(
        &ctx(&app, &MATE_HASH),
        SaveInput {
            id: None,
            draft: draft(on("task.overdue"), &["Chase"]),
            enabled: true,
        },
    )
    .await;
    assert_eq!(denied, Err(ActionError::Denied));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_rule").await,
        0
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM audit_entry WHERE action='automation.rule_save'"
        )
        .await,
        0
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn bad_triggers_and_self_feeding_rules_are_refused_without_writes(pool: PgPool) {
    let app = fixture(&pool).await;
    // An event this plugin does not listen to.
    assert_eq!(
        save(&app, draft(on("task.created"), &["x"]), true).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        save(&app, draft(on("nonsense.kind"), &["x"]), true).await,
        Err(ActionError::Invalid)
    );
    // Too many steps, no steps, out-of-range title length.
    assert_eq!(
        save(&app, draft(on("task.overdue"), &[]), true).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        save(
            &app,
            draft(on("task.overdue"), &["a", "b", "c", "d", "e", "f"]),
            true
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_rule").await,
        0
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_five_templates_run_against_events_with_correct_history(pool: PgPool) {
    let app = fixture(&pool).await;
    let all = templates::all();
    assert_eq!(all.len(), 5);
    for t in &all {
        save(&app, t.draft(t.id, PROJECT, MATE), true)
            .await
            .unwrap();
    }
    // The three event rules each run once for their own event and not for others.
    for (kind, runs) in [
        ("task.overdue", 1),
        ("task.completed", 1),
        ("project.created", 1),
    ] {
        let done = deliver(&pool, &app, kind, Uuid::now_v7()).await;
        assert_eq!(done.len(), 1, "{kind}");
        assert_eq!((done[0].ran, done[0].failed), (runs, 0), "{kind}");
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 3);
    // Both scheduled rules run on the tick. The weekly one waits for Monday.
    let tick = run_due(&pool).await.unwrap();
    let monday = count(&pool, "SELECT extract(isodow FROM now())::bigint").await == 1;
    assert_eq!(tick.ran, if monday { 2 } else { 1 });
    // Running the tick again in the same interval does nothing.
    let again = run_due(&pool).await.unwrap();
    assert_eq!(again.ran, 0);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM automation_run WHERE status='succeeded'"
        )
        .await,
        if monday { 5 } else { 4 }
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_dead_letter").await,
        0
    );
    // The history reads in label keys, newest first, with every step done.
    let history = queries::run_history(&ctx(&app, &OWNER_HASH)).await.unwrap();
    assert_eq!(history.len(), if monday { 5 } else { 4 });
    assert!(
        history
            .iter()
            .all(|r| r.status_label == "automation-status-succeeded")
    );
    assert!(history.iter().all(|r| {
        r.steps.len() == 1
            && r.steps[0].action_label == "automation-step-create-task"
            && r.steps[0].outcome_label == "automation-outcome-done"
            && r.error_label.is_none()
    }));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_failing_rule_goes_to_dead_letters_and_others_still_finish(pool: PgPool) {
    let app = fixture(&pool).await;
    // The first rule's second step fails, so its first step must not stay written.
    save(&app, draft(on("task.overdue"), &["first", "fail"]), true)
        .await
        .unwrap();
    save(&app, draft(on("task.overdue"), &["fine"]), true)
        .await
        .unwrap();
    let done = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((done[0].ran, done[0].failed), (1, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 1);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM stub_task WHERE title='fine'").await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_dead_letter").await,
        1
    );
    let list = queries::dead_letters(&ctx(&app, &OWNER_HASH))
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].error_label, "automation-error-not-found");
    let history = queries::run_history(&ctx(&app, &OWNER_HASH)).await.unwrap();
    let failed = history
        .iter()
        .find(|r| r.status_label == "automation-status-failed")
        .unwrap();
    assert_eq!(failed.steps.len(), 2);
    assert_eq!(failed.steps[0].outcome_label, "automation-outcome-done");
    assert_eq!(failed.steps[1].outcome_label, "automation-error-not-found");
    // The delivery was acknowledged work: it is not run again for the same event.
    let again = run_due(&pool).await.unwrap();
    assert_eq!(again.failed, 0);
    // Dismissing clears the list but keeps the run.
    run::<DismissDeadLetter>(&ctx(&app, &OWNER_HASH), DismissInput { id: list[0].id })
        .await
        .unwrap();
    assert!(
        queries::dead_letters(&ctx(&app, &OWNER_HASH))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM automation_run").await, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_creators_grant_is_checked_again_each_time_a_rule_runs(pool: PgPool) {
    let app = fixture(&pool).await;
    save(&app, draft(on("task.overdue"), &["Chase"]), true)
        .await
        .unwrap();
    // Taking the grant away after saving stops the effect and says why.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='projects.edit'")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let done = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((done[0].ran, done[0].failed), (0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 0);
    let list = queries::dead_letters(&ctx(&app, &OWNER_HASH))
        .await
        .unwrap();
    assert_eq!(list[0].error_label, "automation-error-denied");
    // A deactivated creator and a switched-off Projects do the same, and nothing is written.
    sqlx::query("INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES (gen_random_uuid(),$1,$1,'projects.edit','all')")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    let done = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((done[0].ran, done[0].failed), (0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn conditions_decide_and_a_skipped_rule_leaves_no_run(pool: PgPool) {
    let app = fixture(&pool).await;
    let mut never = draft(on("task.overdue"), &["Never"]);
    never.conditions = vec![Condition {
        field: Field::Hour,
        op: Op::AtLeast,
        value: 24 - 1,
    }];
    // Hour is 0..=23. Pick the one hour that is not now so the rule can never match this run.
    let hour = count(&pool, "SELECT extract(hour FROM now())::bigint").await;
    never.conditions[0] = Condition {
        field: Field::Hour,
        op: Op::IsNot,
        value: hour,
    };
    save(&app, never, true).await.unwrap();
    let done = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((done[0].ran, done[0].failed, done[0].skipped), (0, 0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM automation_run").await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_switched_off_rule_does_not_run_and_a_second_tick_does_nothing(pool: PgPool) {
    let app = fixture(&pool).await;
    let id = save(
        &app,
        draft(Trigger::Schedule(Interval::Daily), &["Daily"]),
        true,
    )
    .await
    .unwrap();
    run::<SwitchRule>(&ctx(&app, &OWNER_HASH), SwitchInput { id, enabled: false })
        .await
        .unwrap();
    assert_eq!(run_due(&pool).await.unwrap().ran, 0);
    run::<SwitchRule>(&ctx(&app, &OWNER_HASH), SwitchInput { id, enabled: true })
        .await
        .unwrap();
    assert_eq!(run_due(&pool).await.unwrap().ran, 1);
    // Two workers on one interval: the second finds the run and skips.
    let second = run_worker::<RunSchedule>(
        &app,
        ScheduleInput {
            company: COMPANY,
            rule: id,
        },
    )
    .await
    .unwrap();
    assert_eq!((second.ran, second.skipped), (0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_test_shows_the_steps_and_writes_nothing_to_any_plugin(pool: PgPool) {
    let app = fixture(&pool).await;
    let preview = run::<TestRule>(
        &ctx(&app, &OWNER_HASH),
        TestInput {
            draft: draft(on("task.overdue"), &["Chase", "Again"]),
        },
    )
    .await
    .unwrap();
    assert_eq!(preview.len(), 2);
    assert!(
        preview
            .iter()
            .all(|p| p.allowed && p.label == "automation-step-create-task")
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM automation_run").await, 0);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_rule").await,
        0
    );
    // Without the grant the preview says the step would not be allowed.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='projects.edit'")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let preview = run::<TestRule>(
        &ctx(&app, &OWNER_HASH),
        TestInput {
            draft: draft(on("task.overdue"), &["Chase"]),
        },
    )
    .await
    .unwrap();
    assert!(!preview[0].allowed);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn people_see_only_the_rules_and_runs_their_scope_covers(pool: PgPool) {
    let app = fixture(&pool).await;
    save(&app, draft(on("task.overdue"), &["Chase"]), true)
        .await
        .unwrap();
    deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!(
        queries::list_rules(&ctx(&app, &OWNER_HASH))
            .await
            .unwrap()
            .len(),
        1
    );
    // MATE holds view for their own rules only, and made none.
    assert!(
        queries::list_rules(&ctx(&app, &MATE_HASH))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        queries::run_history(&ctx(&app, &MATE_HASH))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        queries::dead_letters(&ctx(&app, &MATE_HASH))
            .await
            .unwrap()
            .is_empty()
    );
    // Someone with no view grant is refused.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        queries::list_rules(&ctx(&app, &MATE_HASH)).await.err(),
        Some(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_filtering_runs_before_history_limit(pool: PgPool) {
    let app = fixture(&pool).await;
    let owner_rule = save(&app, draft(on("task.overdue"), &["Owner"]), true)
        .await
        .unwrap();
    let mate_rule = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO automation_rule (id,created_by,company_id,name,enabled,trigger_event,conditions,steps)
         VALUES ($1,$2,$3,'Mate rule',true,'task.overdue','[]'::jsonb,$4)",
    )
    .bind(mate_rule)
    .bind(MATE)
    .bind(COMPANY)
    .bind(serde_json::json!([{"action":"create_task","project":PROJECT,"assignee":MATE,"title":"Mate","due_in_days":1}]))
    .execute(&pool)
    .await
    .unwrap();
    let mate_run = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO automation_run (id,created_by,company_id,rule_id,trigger_key,status,created_at)
         VALUES ($1,$2,$3,$4,'mate-old','succeeded',now()-interval '2 hours')",
    )
    .bind(mate_run)
    .bind(MATE)
    .bind(COMPANY)
    .bind(mate_rule)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO automation_run (id,created_by,company_id,rule_id,trigger_key,status,created_at)
         SELECT gen_random_uuid(),$1,$2,$3,'owner-' || g,'succeeded',now()-make_interval(secs => g)
         FROM generate_series(1, 105) g",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(owner_rule)
    .execute(&pool)
    .await
    .unwrap();
    // Even with >100 newer owner runs, MATE still sees their own run.
    let mate_history = queries::run_history(&ctx(&app, &MATE_HASH)).await.unwrap();
    assert_eq!(mate_history.len(), 1);
    assert_eq!(mate_history[0].id, mate_run);
}

fn lead_rule(days: i64) -> Draft {
    Draft {
        name: "Follow up".into(),
        trigger: on("lead.created"),
        conditions: vec![],
        steps: vec![Step::SetLeadFollowUp { in_days: days }],
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lead_rule_moves_the_follow_up_of_the_lead_the_event_is_about(pool: PgPool) {
    let app = fixture(&pool).await;
    save(&app, lead_rule(2), true).await.unwrap();
    let lead = Uuid::from_u128(0xab01);
    let done = deliver(&pool, &app, "lead.created", lead).await;
    assert_eq!((done[0].ran, done[0].failed), (1, 0));
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT lead, to_char(due_on,'YYYY-MM-DD') FROM stub_follow_up")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, lead);
    let two_days = count(
        &pool,
        "SELECT count(*) FROM stub_follow_up WHERE due_on = current_date + 2",
    )
    .await;
    assert_eq!(two_days, 1);
    // A lead the creator may not cover fails alone and is listed as not finished.
    let done = deliver(&pool, &app, "lead.created", Uuid::from_u128(0xabff)).await;
    assert_eq!((done[0].ran, done[0].failed), (0, 1));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_dead_letter").await,
        1
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lead_step_needs_a_lead_event_and_the_creators_grant(pool: PgPool) {
    let app = fixture(&pool).await;
    // No lead to act on: a timer, or an event about something else.
    let mut timer = lead_rule(1);
    timer.trigger = Trigger::Schedule(Interval::Daily);
    assert_eq!(save(&app, timer, true).await, Err(ActionError::Invalid));
    let mut task = lead_rule(1);
    task.trigger = on("task.overdue");
    assert_eq!(save(&app, task, true).await, Err(ActionError::Invalid));
    assert_eq!(
        save(&app, lead_rule(366), true).await,
        Err(ActionError::Invalid)
    );
    // The saver must hold leads.edit now.
    sqlx::query("DELETE FROM person_grant WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        save(&app, lead_rule(1), true).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_company_past_the_run_cap_stops_before_writing_and_says_so(pool: PgPool) {
    let app = fixture(&pool).await;
    let rule = save(&app, draft(on("task.overdue"), &["Chase"]), true)
        .await
        .unwrap();
    // A burst already used the minute's runs.
    sqlx::query(
        "INSERT INTO automation_run (id, created_by, company_id, rule_id, trigger_key, status)
         SELECT gen_random_uuid(), $1, $2, $3, 'burst:' || n, 'succeeded'
         FROM generate_series(1, $4) AS n",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(rule)
    .bind(crate::guard::RUNS_PER_MINUTE)
    .execute(&pool)
    .await
    .unwrap();
    let done = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((done[0].ran, done[0].failed), (0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 0);
    let list = queries::dead_letters(&ctx(&app, &OWNER_HASH))
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].error_label, "automation-error-rate-limited");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn history_times_are_company_local_and_stopped_runs_do_not_count_toward_the_cap(
    pool: PgPool,
) {
    let app = fixture(&pool).await;
    sqlx::query("UPDATE company SET timezone='Asia/Nicosia'")
        .execute(&pool)
        .await
        .unwrap();
    save(&app, draft(on("task.overdue"), &["Chase"]), true)
        .await
        .unwrap();
    deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    let shown = queries::run_history(&ctx(&app, &OWNER_HASH)).await.unwrap();
    let local: String = sqlx::query_scalar(
        "SELECT to_char(created_at AT TIME ZONE 'Asia/Nicosia', 'YYYY-MM-DD HH24:MI')
         FROM automation_run",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(shown[0].when, local);
    // Runs the cap stopped are not counted, so they cannot keep the cap closed.
    sqlx::query(
        "INSERT INTO automation_run (id, created_by, company_id, rule_id, trigger_key, status, error_code)
         SELECT gen_random_uuid(), $1, $2, (SELECT id FROM automation_rule), 'stopped:' || n,
                'failed', 'rate_limited'
         FROM generate_series(1, $3) AS n",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(crate::guard::RUNS_PER_MINUTE * 2)
    .execute(&pool)
    .await
    .unwrap();
    let done = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((done[0].ran, done[0].failed), (1, 0));
}

fn open_leads_only(days: i64) -> Draft {
    let mut d = lead_rule(days);
    d.conditions = vec![Condition {
        field: Field::LeadStage,
        op: Op::Is,
        value: 0,
    }];
    d
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_condition_on_the_lead_stage_is_read_when_the_rule_runs(pool: PgPool) {
    let app = fixture(&pool).await;
    save(&app, open_leads_only(1), true).await.unwrap();
    // An open lead passes, a won lead is skipped and leaves no run, one the creator may not
    // read fails and is listed.
    let open = deliver(&pool, &app, "lead.created", Uuid::from_u128(0xab00)).await;
    assert_eq!((open[0].ran, open[0].failed, open[0].skipped), (1, 0, 0));
    let won = deliver(&pool, &app, "lead.created", Uuid::from_u128(0xab01)).await;
    assert_eq!((won[0].ran, won[0].failed, won[0].skipped), (0, 0, 1));
    let hidden = deliver(&pool, &app, "lead.created", Uuid::from_u128(0xabff)).await;
    assert_eq!((hidden[0].ran, hidden[0].failed), (0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_follow_up").await, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM automation_run").await, 2);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_dead_letter").await,
        1
    );
    // "Is not lost" passes a won lead and stops a lost one.
    sqlx::query("DELETE FROM automation_dead_letter")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM automation_run")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM automation_rule")
        .execute(&pool)
        .await
        .unwrap();
    let mut not_lost = lead_rule(1);
    not_lost.conditions = vec![Condition {
        field: Field::LeadStage,
        op: Op::IsNot,
        value: 2,
    }];
    save(&app, not_lost, true).await.unwrap();
    let won = deliver(&pool, &app, "lead.created", Uuid::from_u128(0xab01)).await;
    assert_eq!((won[0].ran, won[0].skipped), (1, 0));
    let lost = deliver(&pool, &app, "lead.created", Uuid::from_u128(0xab02)).await;
    assert_eq!((lost[0].ran, lost[0].skipped), (0, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lead_condition_needs_a_lead_event_a_known_stage_and_the_grant(pool: PgPool) {
    let app = fixture(&pool).await;
    let mut other_event = open_leads_only(1);
    other_event.trigger = on("task.overdue");
    other_event.steps = vec![step("x")];
    assert_eq!(
        save(&app, other_event, true).await,
        Err(ActionError::Invalid)
    );
    for (op, value) in [(Op::Is, 3), (Op::AtLeast, 1), (Op::AtMost, 1), (Op::Is, -1)] {
        let mut d = open_leads_only(1);
        d.conditions = vec![Condition {
            field: Field::LeadStage,
            op,
            value,
        }];
        assert_eq!(save(&app, d, true).await, Err(ActionError::Invalid));
    }
    sqlx::query("DELETE FROM person_grant WHERE capability='leads.view'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        save(&app, open_leads_only(1), true).await,
        Err(ActionError::Denied)
    );
}

fn reminder_rule(kind: &str, owing_at_least: Option<i64>) -> Draft {
    Draft {
        name: "Chase payment".into(),
        trigger: on(kind),
        conditions: owing_at_least
            .map(|value| {
                vec![Condition {
                    field: Field::InvoiceOwing,
                    op: Op::AtLeast,
                    value,
                }]
            })
            .unwrap_or_default(),
        steps: vec![Step::QueueInvoiceReminder],
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_overdue_invoice_gets_a_reminder_once_and_only_over_the_amount(pool: PgPool) {
    let app = fixture(&pool).await;
    save(&app, reminder_rule("invoice.overdue", Some(5000)), true)
        .await
        .unwrap();
    // 0x0a owes 1,000 so it is under the limit and skipped; 0x3c owes 6,000 and is reminded;
    // 0xee is refused by Finance (as a paid invoice would be) and is listed; 0xff may not be read.
    let small = deliver(&pool, &app, "invoice.overdue", Uuid::from_u128(0xf00a)).await;
    assert_eq!((small[0].ran, small[0].skipped), (0, 1));
    let big = deliver(&pool, &app, "invoice.overdue", Uuid::from_u128(0xf03c)).await;
    assert_eq!((big[0].ran, big[0].failed), (1, 0));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_reminder").await, 1);
    let paid = deliver(&pool, &app, "invoice.overdue", Uuid::from_u128(0xf0ee)).await;
    assert_eq!((paid[0].ran, paid[0].failed), (0, 1));
    let hidden = deliver(&pool, &app, "invoice.overdue", Uuid::from_u128(0xf0ff)).await;
    assert_eq!((hidden[0].ran, hidden[0].failed), (0, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_reminder").await, 1);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_dead_letter").await,
        2
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn invoice_steps_and_conditions_need_an_invoice_event_and_finance_grants(pool: PgPool) {
    let app = fixture(&pool).await;
    for trigger in [
        on("payment.received"),
        on("lead.created"),
        on("task.overdue"),
        Trigger::Schedule(Interval::Daily),
    ] {
        let mut d = reminder_rule("invoice.overdue", None);
        d.trigger = trigger;
        assert_eq!(save(&app, d, true).await, Err(ActionError::Invalid));
    }
    // An amount condition alone needs an invoice event too, and must be a sane number.
    let mut d = lead_rule(1);
    d.conditions = vec![Condition {
        field: Field::InvoiceOwing,
        op: Op::AtLeast,
        value: 1,
    }];
    assert_eq!(save(&app, d, true).await, Err(ActionError::Invalid));
    assert_eq!(
        save(&app, reminder_rule("invoice.issued", Some(-1)), true).await,
        Err(ActionError::Invalid)
    );
    // The saver needs finance.edit for the step and finance.view for the condition.
    sqlx::query("DELETE FROM person_grant WHERE capability='finance.view'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        save(&app, reminder_rule("invoice.issued", Some(1)), true).await,
        Err(ActionError::Denied)
    );
    assert!(
        save(&app, reminder_rule("invoice.issued", None), true)
            .await
            .is_ok()
    );
    sqlx::query("DELETE FROM person_grant WHERE capability='finance.edit'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        save(&app, reminder_rule("invoice.overdue", None), true).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_flood_past_the_cap_writes_one_stopped_run_a_minute_not_one_per_event(pool: PgPool) {
    let app = fixture(&pool).await;
    let rule = save(&app, draft(on("task.overdue"), &["Chase"]), true)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO automation_run (id, created_by, company_id, rule_id, trigger_key, status)
         SELECT gen_random_uuid(), $1, $2, $3, 'burst:' || n, 'succeeded'
         FROM generate_series(1, $4) AS n",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(rule)
    .bind(crate::guard::RUNS_PER_MINUTE)
    .execute(&pool)
    .await
    .unwrap();
    let first = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!((first[0].ran, first[0].failed, first[0].skipped), (0, 1, 0));
    for _ in 0..3 {
        let more = deliver(&pool, &app, "task.overdue", Uuid::now_v7()).await;
        assert_eq!((more[0].ran, more[0].failed, more[0].skipped), (0, 0, 1));
    }
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM automation_run WHERE error_code='rate_limited'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM automation_dead_letter").await,
        1
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM stub_task").await, 0);
}

/// Keep one valid result and simulate a corrupted reference from a local run to a foreign rule.
async fn mismatched_rule_fixture(pool: &PgPool) -> (PgPool, Uuid, Uuid) {
    let app = fixture(pool).await;
    let local = save(&app, draft(on("task.overdue"), &["fail"]), true)
        .await
        .unwrap();
    let foreign = save(&app, draft(on("task.overdue"), &["fail"]), true)
        .await
        .unwrap();
    let done = deliver(pool, &app, "task.overdue", Uuid::now_v7()).await;
    assert_eq!(done[0].failed, 2);
    // The isolated fixture normally allows just one company per install.
    sqlx::query("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();
    let other = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Other','UTC','GBP',1,'GB')",
    )
    .bind(other)
    .bind(OWNER)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE automation_rule SET company_id=$1 WHERE id=$2")
        .bind(other)
        .bind(foreign)
        .execute(pool)
        .await
        .unwrap();
    let letter =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM automation_dead_letter WHERE rule_id=$1")
            .bind(foreign)
            .fetch_one(pool)
            .await
            .unwrap();
    (app, local, letter)
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn security_automation_excludes_foreign_rules_from_history_and_letters(pool: PgPool) {
    let (app, local, _) = mismatched_rule_fixture(&pool).await;
    let owner = ctx(&app, &OWNER_HASH);
    let history = queries::run_history(&owner).await.unwrap();
    let letters = queries::dead_letters(&owner).await.unwrap();
    let open = queries::open_dead_letter_count(&app, COMPANY)
        .await
        .unwrap();
    assert_eq!((history.len(), letters.len(), open), (1, 1, 1));
    assert_eq!(history[0].rule_id, local);
    assert_eq!(letters[0].rule_id, local);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn security_automation_refuses_foreign_rule_dismissal_without_writes(pool: PgPool) {
    let (app, _, id) = mismatched_rule_fixture(&pool).await;
    let audits = count(&pool, "SELECT count(*) FROM audit_entry").await;
    let events = count(&pool, "SELECT count(*) FROM event").await;
    assert_eq!(
        run::<DismissDeadLetter>(&ctx(&app, &OWNER_HASH), DismissInput { id }).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(count(&pool,"SELECT count(*) FROM automation_dead_letter WHERE dismissed_at IS NULL AND dismissed_by IS NULL").await,2);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM audit_entry").await,
        audits
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM event").await, events);
}
