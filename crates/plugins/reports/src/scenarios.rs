//! The milestone criterion: the daily digest arrives with correct counts. Each action also
//! has an allowed, a refused and an audit test.
use crate::actions::{
    BuildDueInput, BuildInput, DigestBuild, DigestBuildDue, DigestEmailQueue, DigestMark,
    DigestSchedule, DigestWhatsappSend, EmailQueueInput, MarkInput, Outcome, ScheduleInput,
    WhatsappInput,
};
use crate::deliver::{self, Digest};
use crate::queries::{dashboard, my_schedules};
use crate::testing::*;
use backbone_core::actions::outbox::{self, Template};
use backbone_core::actions::{ActionError, run, run_system};
use backbone_core::brand::Kit;
use backbone_core::calls::{self, CallFuture, CallOutput};
use sqlx::PgPool;
use uuid::Uuid;

fn schedule(person: Option<Uuid>) -> ScheduleInput {
    ScheduleInput {
        id: None,
        person,
        frequency: "daily".into(),
        channel: "email".into(),
        send_at: "00:00".into(),
        enabled: true,
    }
}

/// Make a schedule look as if it was set up a few days ago, so yesterday's period counts.
async fn age(pool: &PgPool, id: Uuid) {
    sqlx::query(
        "UPDATE reports_digest_schedule SET created_at = now() - interval '3 days' WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

/// Yesterday: OWNER 2 tasks added, MATE 1 task added, OUTSIDER 1 new lead, the foreign
/// company 5 tasks added. The day before: OWNER 3 tasks added. A kind that is not listed.
async fn seed(pool: &PgPool) {
    events(pool, OWNER, "task.created", 1, 2).await;
    events(pool, MATE, "task.created", 1, 1).await;
    events(pool, OUTSIDER, "lead.created", 1, 1).await;
    events(pool, FOREIGN, "task.created", 1, 5).await;
    events(pool, OWNER, "task.created", 2, 3).await;
    events(pool, OWNER, "project.created", 1, 4).await;
}

async fn digest_counts(pool: &PgPool, id: Uuid) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (counts->>'task.created')::bigint,(counts->>'lead.created')::bigint,
                (counts->>'task.completed')::bigint FROM reports_digest WHERE id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn build_for_owner(pool: &PgPool) -> (Uuid, Uuid) {
    let schedule_id = run::<DigestSchedule>(&ctx(pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(pool, schedule_id).await;
    let digest = run::<DigestBuild>(
        &ctx(pool, &OWNER_HASH),
        BuildInput {
            schedule: schedule_id,
        },
    )
    .await
    .unwrap()
    .expect("a digest is built");
    (schedule_id, digest)
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_daily_digest_counts_what_the_person_did(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    seed(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    assert_eq!(digest_counts(&pool, digest).await, (2, 0, 0));
    let row: (String, String, String) = sqlx::query_as(
        "SELECT status, period_start::text, period_end::text FROM reports_digest WHERE id=$1",
    )
    .bind(digest)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, "queued");
    assert_eq!(row.1, row.2);
    // The counts hold numbers by kind and nothing about people.
    let counts: String = sqlx::query_scalar("SELECT counts::text FROM reports_digest")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!counts.contains(&OWNER.to_string()) && !counts.contains("Owner"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_adds_team_mates_and_all_scope_adds_everyone_in_the_company(pool: PgPool) {
    fixture(&pool, "team").await;
    foreign_company(&pool).await;
    seed(&pool).await;
    let (_, team) = build_for_owner(&pool).await;
    // OWNER and MATE share a team; OUTSIDER and the other company are left out.
    assert_eq!(digest_counts(&pool, team).await, (3, 0, 0));
    sqlx::query("UPDATE person_grant SET scope='all' WHERE capability='reports.view'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM reports_digest")
        .execute(&pool)
        .await
        .unwrap();
    let schedule_id: Uuid = sqlx::query_scalar("SELECT id FROM reports_digest_schedule")
        .fetch_one(&pool)
        .await
        .unwrap();
    let all = run::<DigestBuild>(
        &ctx(&pool, &OWNER_HASH),
        BuildInput {
            schedule: schedule_id,
        },
    )
    .await
    .unwrap()
    .unwrap();
    // Three tasks and one lead; the 5 tasks of the other company stay out.
    assert_eq!(digest_counts(&pool, all).await, (3, 1, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_day_is_the_companys_local_day(pool: PgPool) {
    fixture(&pool, "own").await;
    sqlx::query("UPDATE company SET timezone='Europe/Helsinki'")
        .execute(&pool)
        .await
        .unwrap();
    // Local yesterday 00:30 and 23:30 count; local day before 23:30 and local today 00:30 do not.
    for (days_back, time, n) in [
        (1, "00:30", 1),
        (1, "23:30", 1),
        (2, "23:30", 4),
        (0, "00:30", 8),
    ] {
        sqlx::query(
            "INSERT INTO event (id,created_by,kind,subject,created_at)
             SELECT gen_random_uuid(),$1,'task.created',gen_random_uuid(),
                    (((now() AT TIME ZONE 'Europe/Helsinki')::date - $2) + $3::time) AT TIME ZONE 'Europe/Helsinki'
             FROM generate_series(1,$4)",
        )
        .bind(OWNER)
        .bind(days_back)
        .bind(time)
        .bind(n)
        .execute(&pool)
        .await
        .unwrap();
    }
    let (_, digest) = build_for_owner(&pool).await;
    assert_eq!(digest_counts(&pool, digest).await.0, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn building_twice_makes_one_digest(pool: PgPool) {
    fixture(&pool, "own").await;
    seed(&pool).await;
    let (schedule_id, _) = build_for_owner(&pool).await;
    let again = run::<DigestBuild>(
        &ctx(&pool, &OWNER_HASH),
        BuildInput {
            schedule: schedule_id,
        },
    )
    .await
    .unwrap();
    assert_eq!(again, None);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM reports_digest")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    // One audit entry and one event for the build; the second run wrote neither.
    let audits: Vec<(Uuid, String, Uuid)> =
        sqlx::query_as("SELECT actor,action,subject FROM audit_entry WHERE action='reports.digest_build' ORDER BY at")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[0].0, OWNER);
    let built: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='digest.built'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(built, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_new_schedule_does_not_build_a_period_that_ended_before_it_existed(pool: PgPool) {
    fixture(&pool, "own").await;
    seed(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    let built = run::<DigestBuild>(&ctx(&pool, &OWNER_HASH), BuildInput { schedule: id })
        .await
        .unwrap();
    assert_eq!(built, None);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_person_who_lost_the_report_grant_gets_a_skipped_period_once(pool: PgPool) {
    fixture(&pool, "own").await;
    seed(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(&pool, id).await;
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='reports.view'")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let digest = run::<DigestBuild>(&ctx(&pool, &OWNER_HASH), BuildInput { schedule: id })
        .await
        .unwrap()
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM reports_digest WHERE id=$1")
        .bind(digest)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "skipped");
    assert!(deliver::due_digests(&pool, 10).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn building_is_refused_for_a_plugin_that_is_off_or_for_someone_else(pool: PgPool) {
    fixture(&pool, "own").await;
    seed(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(&pool, id).await;
    // MATE has only own scope, so cannot build OWNER's digest.
    let refused = run::<DigestBuild>(&ctx(&pool, &MATE_HASH), BuildInput { schedule: id }).await;
    assert_eq!(refused, Err(ActionError::Denied));
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='reports'")
        .execute(&pool)
        .await
        .unwrap();
    let off = run::<DigestBuild>(&ctx(&pool, &OWNER_HASH), BuildInput { schedule: id }).await;
    assert_eq!(off, Err(ActionError::PluginDisabled));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM reports_digest")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='reports'")
        .execute(&pool)
        .await
        .unwrap();
    run::<DigestBuild>(&ctx(&pool, &OWNER_HASH), BuildInput { schedule: id })
        .await
        .unwrap()
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_schedule_cannot_be_built_from_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let foreign_schedule = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO reports_digest_schedule (id,created_by,company_id,person_id,frequency,channel,send_at,created_at)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a2',$2,'daily','email','00:00',now()-interval '3 days')",
    )
    .bind(foreign_schedule)
    .bind(FOREIGN)
    .execute(&pool)
    .await
    .unwrap();
    let refused = run::<DigestBuild>(
        &ctx(&pool, &OWNER_HASH),
        BuildInput {
            schedule: foreign_schedule,
        },
    )
    .await;
    assert_eq!(refused, Err(ActionError::NotFound));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn schedule_allowed_audited_and_refused(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    let audits: Vec<(Uuid, String)> = sqlx::query_as("SELECT actor,action FROM audit_entry")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(audits, [(OWNER, "reports.digest_schedule".to_owned())]);
    let rows = my_schedules(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].id, rows[0].send_at.as_str(), rows[0].enabled),
        (id, "00:00", true)
    );
    // Disable it, and move the time.
    let mut edit = schedule(None);
    edit.id = Some(id);
    edit.enabled = false;
    edit.send_at = "07:30".into();
    run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), edit)
        .await
        .unwrap();
    let rows = my_schedules(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(
        (rows[0].send_at.as_str(), rows[0].enabled),
        ("07:30", false)
    );

    let count = |p: &PgPool| {
        let p = p.clone();
        async move {
            sqlx::query_as::<_, (i64, i64, i64)>(
                "SELECT (SELECT count(*) FROM reports_digest_schedule),(SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
            )
            .fetch_one(&p)
            .await
            .unwrap()
        }
    };
    let before = count(&pool).await;
    // Another person's schedule needs All scope.
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(Some(MATE))).await,
        Err(ActionError::Denied)
    );
    // The same person, frequency and channel twice is a conflict.
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None)).await,
        Err(ActionError::Conflict)
    );
    // Bad times are refused before anything is written.
    let mut bad = schedule(None);
    bad.send_at = "24:00".into();
    bad.frequency = "weekly".into();
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), bad).await,
        Err(ActionError::Invalid)
    );
    // A person with no report grant is refused.
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OUTSIDER_HASH), schedule(None)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(count(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn all_scope_sets_a_schedule_for_someone_in_the_company_only(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(Some(MATE)))
        .await
        .unwrap();
    let person: Uuid =
        sqlx::query_scalar("SELECT person_id FROM reports_digest_schedule WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(person, MATE);
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(Some(FOREIGN))).await,
        Err(ActionError::NotFound)
    );
    // A schedule's person never changes.
    let mut edit = schedule(Some(OWNER));
    edit.id = Some(id);
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), edit).await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn schedule_is_refused_while_the_plugin_is_off(pool: PgPool) {
    fixture(&pool, "own").await;
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='reports'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None)).await,
        Err(ActionError::PluginDisabled)
    );
    assert!(matches!(
        dashboard(&ctx(&pool, &OWNER_HASH)).await,
        Err(ActionError::PluginDisabled)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_dashboard_counts_by_scope_and_never_the_other_company(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    events(&pool, OWNER, "task.created", 0, 2).await;
    events(&pool, MATE, "task.created", 0, 1).await;
    events(&pool, OUTSIDER, "task.completed", 0, 4).await;
    events(&pool, FOREIGN, "task.created", 0, 9).await;
    let total = |d: &crate::queries::Dashboard, kind: &str| {
        d.month.iter().find(|c| c.kind == kind).unwrap().total
    };
    let own = dashboard(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!((own.scope, total(&own, "task.created")), ("own", 2));
    let set = |scope: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE person_grant SET scope=$1 WHERE capability='reports.view'")
                .bind(scope)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set("team").await;
    let team = dashboard(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(
        (
            team.scope,
            total(&team, "task.created"),
            total(&team, "task.completed")
        ),
        ("team", 3, 0)
    );
    set("all").await;
    let all = dashboard(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(
        (
            all.scope,
            total(&all, "task.created"),
            total(&all, "task.completed")
        ),
        ("all", 3, 4)
    );
    assert_eq!(
        total(&all, "task.created"),
        all.today
            .iter()
            .find(|c| c.kind == "task.created")
            .unwrap()
            .total
    );
    // No grant, no numbers.
    assert!(matches!(
        dashboard(&ctx(&pool, &OUTSIDER_HASH)).await,
        Err(ActionError::Denied)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_screen_shows_numbers_and_schedules_under_the_app_role(pool: PgPool) {
    fixture(&pool, "own").await;
    let app = as_app(&pool).await;
    events(&pool, OWNER, "task.created", 0, 2).await;
    let screen = crate::screens::screen(&ctx(&app, &OWNER_HASH), "")
        .await
        .unwrap();
    assert_eq!(screen.title, "reports-title");
    assert!(screen.blocks.len() >= 4);
    assert!(matches!(
        crate::screens::screen(&ctx(&app, &OWNER_HASH), "nowhere").await,
        Err(ActionError::NotFound)
    ));
    // Setting up and building a digest needs only the grants init-app.sh gives the app.
    events(&pool, OWNER, "task.created", 1, 2).await;
    let (_, digest) = build_for_owner_with(&app, &pool).await;
    assert_eq!(digest_counts(&pool, digest).await.0, 2);
}

async fn build_for_owner_with(app: &PgPool, admin: &PgPool) -> (Uuid, Uuid) {
    let id = run::<DigestSchedule>(&ctx(app, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(admin, id).await;
    let digest = run::<DigestBuild>(&ctx(app, &OWNER_HASH), BuildInput { schedule: id })
        .await
        .unwrap()
        .unwrap();
    (id, digest)
}

fn kit() -> Kit {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../brand");
    Kit::load(
        &root,
        "default",
        include_str!("../../../web/locales/en-GB.ftl"),
    )
    .unwrap()
}

fn sample() -> Digest {
    Digest {
        id: Uuid::from_u128(1),
        person: OWNER,
        channel: "email".into(),
        frequency: "daily".into(),
        period_start: "2027-01-04".into(),
        period_end: "2027-01-04".into(),
        counts: crate::queries::KINDS
            .iter()
            .enumerate()
            .map(|(i, (kind, _))| ((*kind).to_owned(), if i == 0 { 2 } else { 0 }))
            .chain([("project.created".to_owned(), 7)])
            .collect(),
    }
}

#[test]
fn the_email_says_counts_in_plain_words_with_the_kits_name() {
    let kit = kit();
    let (subject, body) = deliver::render_email(&kit, &sample()).unwrap();
    assert_eq!(
        subject,
        format!("{}: your daily summary for 2027-01-04", kit.name)
    );
    assert!(body.starts_with(&format!(
        "Here is what happened in {} for 2027-01-04.\r\n\r\nTasks added: 2\r\n",
        kit.name
    )));
    assert!(body.contains("Invoices sent: 0\r\n"));
    // A kind with no label is never shown.
    assert!(!body.contains("project") && !body.contains(": 7"));
    assert!(body.ends_with(
        "This summary shows counts only. You can change when it arrives under Reports."
    ));
    // The longest digest (a monthly one naming every kind) fits what the outgoing queue takes.
    let mut longest = sample();
    longest.frequency = "monthly".into();
    longest.period_start = "2027-01-01".into();
    longest.period_end = "2027-01-31".into();
    let (subject, body) = deliver::render_email(&kit, &longest).unwrap();
    assert!(subject.len() <= outbox::MAX_SUBJECT && body.len() <= outbox::MAX_BODY);
    let mut empty = sample();
    empty.counts.clear();
    let (_, body) = deliver::render_email(&kit, &empty).unwrap();
    assert!(body.contains("Nothing was recorded in this period."));
}

async fn outbox_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM outbox_message")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_daily_digest_is_queued_once_as_the_text_the_person_will_read(pool: PgPool) {
    backbone_core::fields::install_test_key();
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    seed(&pool).await;
    let app = as_app(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    let due = deliver::due_digests(&app, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!((due[0].id, due[0].person), (digest, OWNER));
    let kit = kit();
    assert_eq!(
        deliver::deliver_emails(&app, &kit).await.unwrap(),
        deliver::Pass {
            handed_over: 1,
            sent: 0,
            failed: 0
        }
    );
    // One digest, one queued message, and the digest says so honestly.
    assert_eq!(outbox_count(&pool).await, 1);
    let row: (String, Option<Uuid>, bool) =
        sqlx::query_as("SELECT status, outbox_message_id, sent_at IS NOT NULL FROM reports_digest")
            .fetch_one(&pool)
            .await
            .unwrap();
    let message: Uuid = sqlx::query_scalar("SELECT id FROM outbox_message")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row, ("handed_over".to_owned(), Some(message), false));
    // Nothing is due any more, so a repeat pass queues nothing and settles nothing.
    assert!(deliver::due_digests(&pool, 10).await.unwrap().is_empty());
    assert_eq!(
        deliver::deliver_queued(&app, &kit).await.unwrap(),
        deliver::Pass::default()
    );
    assert_eq!(outbox_count(&pool).await, 1);
    // The audit entry names the system and the digest, never the text.
    let audit: Vec<(String, Option<Uuid>, Uuid)> = sqlx::query_as(
        "SELECT actor_kind,actor,subject FROM audit_entry WHERE action='reports.digest_email_queue'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, [("system".to_owned(), None, digest)]);
    // The worker's claim sees what the recipient will see: kit words and counts only, sent to
    // the address on the person's record at that moment.
    sqlx::query("UPDATE person SET email='new@example.invalid' WHERE id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let delivery = outbox::claim(&app).await.unwrap().unwrap();
    assert_eq!(delivery.email.as_str(), "new@example.invalid");
    let Template::Rendered { subject, body } = &delivery.template else {
        panic!("a digest is queued as rendered text");
    };
    assert_eq!(
        subject,
        &format!(
            "{}: your daily summary for {}",
            kit.name, due[0].period_start
        )
    );
    assert!(body.contains("Tasks added: 2\r\n"));
    assert!(body.contains("New leads: 0\r\n"));
    assert!(body.contains(&kit.name));
    assert!(!body.contains("project") && !body.contains("example.invalid"));
    // Still handed over while the worker has not finished.
    assert_eq!(
        deliver::settle_emails(&app).await.unwrap(),
        deliver::Pass::default()
    );
    assert_eq!(status_of(&pool, digest).await, "handed_over");
    outbox::finish_sent(&app, delivery).await.unwrap();
    assert_eq!(
        deliver::deliver_queued(&app, &kit).await.unwrap(),
        deliver::Pass {
            handed_over: 0,
            sent: 1,
            failed: 0
        }
    );
    let row: (String, bool) =
        sqlx::query_as("SELECT status, sent_at IS NOT NULL FROM reports_digest")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, ("sent".to_owned(), true));
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='digest.sent' AND subject=$1")
            .bind(digest)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(events, 1);
    // Settled once: marking again does nothing, and nothing new is queued.
    assert!(!deliver::mark(&app, digest, Outcome::Sent).await.unwrap());
    assert_eq!(outbox_count(&pool).await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_person_who_is_no_longer_active_gets_nothing(pool: PgPool) {
    backbone_core::fields::install_test_key();
    fixture(&pool, "own").await;
    seed(&pool).await;
    let app = as_app(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert!(deliver::due_digests(&app, 10).await.unwrap().is_empty());
    assert_eq!(
        deliver::deliver_queued(&app, &kit()).await.unwrap(),
        deliver::Pass::default()
    );
    assert_eq!(outbox_count(&pool).await, 0);
    assert_eq!(status_of(&pool, digest).await, "queued");
    // Even handed straight to the action, the queue refuses and nothing changes.
    let input = EmailQueueInput {
        digest,
        subject: "Summary".into(),
        body: "Counts".into(),
    };
    assert_eq!(
        run_system::<DigestEmailQueue>(&app, input).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(outbox_count(&pool).await, 0);
    assert_eq!(status_of(&pool, digest).await, "queued");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_hand_over_rolls_the_digest_back_and_is_then_marked_failed(pool: PgPool) {
    backbone_core::fields::install_test_key();
    fixture(&pool, "own").await;
    seed(&pool).await;
    let app = as_app(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    let mut input = EmailQueueInput {
        digest,
        subject: "Summary".into(),
        body: "Counts".into(),
    };
    // Text the queue refuses (a control character in the subject, a body over the limit): no
    // message, and the digest is exactly as it was.
    for (subject, body) in [
        ("Sum\nmary".to_owned(), "Counts".to_owned()),
        ("Summary".to_owned(), "x".repeat(outbox::MAX_BODY + 1)),
    ] {
        input.subject = subject;
        input.body = body;
        assert_eq!(
            run_system::<DigestEmailQueue>(&app, input.clone()).await,
            Err(ActionError::Invalid)
        );
        assert_eq!(outbox_count(&pool).await, 0);
        assert_eq!(status_of(&pool, digest).await, "queued");
    }
    // A person with no address cannot be mailed: the pass marks the digest failed once.
    sqlx::query("UPDATE person SET email='' WHERE id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        deliver::deliver_emails(&app, &kit()).await.unwrap(),
        deliver::Pass {
            handed_over: 0,
            sent: 0,
            failed: 1
        }
    );
    assert_eq!(outbox_count(&pool).await, 0);
    assert_eq!(status_of(&pool, digest).await, "failed");
    assert_eq!(
        deliver::deliver_emails(&app, &kit()).await.unwrap(),
        deliver::Pass::default()
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_message_the_queue_gives_up_on_marks_the_digest_failed(pool: PgPool) {
    backbone_core::fields::install_test_key();
    fixture(&pool, "own").await;
    seed(&pool).await;
    let app = as_app(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    let kit = kit();
    deliver::deliver_emails(&app, &kit).await.unwrap();
    // The person leaves before the worker sends: the queue fails the message unsent.
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert!(outbox::claim(&app).await.unwrap().is_none());
    assert_eq!(
        deliver::settle_emails(&app).await.unwrap(),
        deliver::Pass {
            handed_over: 0,
            sent: 0,
            failed: 1
        }
    );
    assert_eq!(status_of(&pool, digest).await, "failed");
    let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='digest.sent'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sent, 0);
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action='reports.digest_mark' AND actor_kind='system'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audits, 1);
    // Not retried: nothing new is queued.
    assert_eq!(
        deliver::deliver_queued(&app, &kit).await.unwrap(),
        deliver::Pass::default()
    );
    assert_eq!(outbox_count(&pool).await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_email_queue_action_is_for_the_system_only_and_while_the_plugin_is_on(pool: PgPool) {
    backbone_core::fields::install_test_key();
    fixture(&pool, "all").await;
    seed(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    let input = EmailQueueInput {
        digest,
        subject: "Summary".into(),
        body: "Counts".into(),
    };
    assert_eq!(
        run::<DigestEmailQueue>(&ctx(&pool, &OWNER_HASH), input.clone()).await,
        Err(ActionError::Denied)
    );
    // A WhatsApp digest is not an email one.
    let whatsapp = queue_whatsapp(&pool, "daily").await;
    let mut other = input.clone();
    other.digest = whatsapp;
    assert_eq!(
        run_system::<DigestEmailQueue>(&pool, other).await,
        Err(ActionError::NotFound)
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='reports'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_system::<DigestEmailQueue>(&pool, input.clone()).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(outbox_count(&pool).await, 0);
    assert!(
        serde_json::from_str::<EmailQueueInput>(
            r#"{"digest":"00000000-0000-0000-0000-000000000001","subject":"s","body":"b","to":"x"}"#
        )
        .is_err()
    );
}

fn fake_digest_send<'a>(
    _: &'a backbone_core::actions::Access,
    input: serde_json::Value,
    _: &'a mut backbone_core::actions::Tx<'_>,
) -> CallFuture<'a> {
    Box::pin(async move {
        // The WhatsApp plugin refuses a number that has not opted in; this stand-in refuses
        // the monthly digests so one test can show both outcomes.
        if input["frequency"] == "monthly" {
            return Err(ActionError::Denied);
        }
        // The company is read from the schedule row, never from an access.
        assert_eq!(input["company"], "00000000-0000-0000-0000-0000000000a1");
        assert!(input["counts"]["task.created"].is_number());
        Ok(CallOutput::default())
    })
}

async fn queue_whatsapp(pool: &PgPool, frequency: &str) -> Uuid {
    // The two events the digest counts, once however many digests a test queues.
    sqlx::query(
        "INSERT INTO event (id,created_at,created_by,kind,subject)
         SELECT gen_random_uuid(),'2027-01-04 12:00+00',$1,'task.created',gen_random_uuid() FROM generate_series(1,2)
         WHERE NOT EXISTS (SELECT 1 FROM event WHERE created_at='2027-01-04 12:00+00')",
    )
    .bind(OWNER)
    .execute(pool)
    .await
    .unwrap();
    let schedule_id = Uuid::now_v7();
    let digest = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO reports_digest_schedule (id,created_by,company_id,person_id,frequency,channel,send_at)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a1',$2,$3,'whatsapp','00:00')",
    )
    .bind(schedule_id)
    .bind(OWNER)
    .bind(frequency)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO reports_digest (id,created_by,schedule_id,period_start,period_end,counts,body)
         VALUES ($1,$2,$3,'2027-01-04','2027-01-04','{\"task.created\": 2}','task.created 2')",
    )
    .bind(digest)
    .bind(OWNER)
    .bind(schedule_id)
    .execute(pool)
    .await
    .unwrap();
    digest
}

async fn whatsapp_on(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES (gen_random_uuid(),$1,'whatsapp',true)",
    )
    .bind(OWNER)
    .execute(pool)
    .await
    .unwrap();
}

async fn status_of(pool: &PgPool, digest: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM reports_digest WHERE id=$1")
        .bind(digest)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_whatsapp_digest_goes_through_the_whatsapp_call_only_when_it_allows_it(pool: PgPool) {
    fixture(&pool, "own").await;
    let app = as_app(&pool).await;
    calls::register("whatsapp.digest_send", fake_digest_send).unwrap();
    whatsapp_on(&pool).await;
    let allowed = queue_whatsapp(&pool, "daily").await;
    run_system::<DigestWhatsappSend>(&app, WhatsappInput { digest: allowed })
        .await
        .unwrap();
    assert_eq!(status_of(&pool, allowed).await, "sent");
    let audit: Vec<(String, Option<Uuid>, Uuid)> = sqlx::query_as(
        "SELECT actor_kind,actor,subject FROM audit_entry WHERE action='reports.digest_whatsapp_send'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, [("system".to_owned(), None, allowed)]);
    let sent: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='digest.sent' AND subject=$1")
            .bind(allowed)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sent, 1);
    // Sent once only.
    assert_eq!(
        run_system::<DigestWhatsappSend>(&app, WhatsappInput { digest: allowed }).await,
        Err(ActionError::NotFound)
    );
    // The call refuses: nothing changes and the digest stays queued for the worker to mark.
    let refused = queue_whatsapp(&pool, "monthly").await;
    assert_eq!(
        run_system::<DigestWhatsappSend>(&app, WhatsappInput { digest: refused }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(status_of(&pool, refused).await, "queued");
    // The delivery pass marks the refused one failed and queues no email.
    let pass = deliver::deliver_queued(&app, &kit()).await.unwrap();
    assert_eq!(
        pass,
        deliver::Pass {
            handed_over: 0,
            sent: 0,
            failed: 1
        }
    );
    assert_eq!(outbox_count(&pool).await, 0);
    assert_eq!(status_of(&pool, refused).await, "failed");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_whatsapp_call_gets_the_company_from_the_schedule_row(pool: PgPool) {
    fixture(&pool, "own").await;
    whatsapp_on(&pool).await;
    calls::register("whatsapp.digest_send", fake_digest_send).unwrap();
    let digest = queue_whatsapp(&pool, "daily").await;
    run_system::<DigestWhatsappSend>(&pool, WhatsappInput { digest })
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_whatsapp_digest_is_refused_while_whatsapp_is_off_or_through_a_session(pool: PgPool) {
    fixture(&pool, "all").await;
    calls::register("whatsapp.digest_send", fake_digest_send).unwrap();
    let digest = queue_whatsapp(&pool, "daily").await;
    // WhatsApp is not switched on in this install.
    assert_eq!(
        run_system::<DigestWhatsappSend>(&pool, WhatsappInput { digest }).await,
        Err(ActionError::PluginDisabled)
    );
    whatsapp_on(&pool).await;
    // No person runs it, whatever their scope: it is a system action.
    for hash in [&OWNER_HASH, &MATE_HASH] {
        assert_eq!(
            run::<DigestWhatsappSend>(&ctx(&pool, hash), WhatsappInput { digest }).await,
            Err(ActionError::Denied)
        );
    }
    assert_eq!(status_of(&pool, digest).await, "queued");
    // The reports plugin off refuses it even as the system.
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='reports'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_system::<DigestWhatsappSend>(&pool, WhatsappInput { digest }).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(status_of(&pool, digest).await, "queued");
}

/// A second company with one enabled schedule that is due, and the grants to be counted.
async fn foreign_schedule(pool: &PgPool) -> Uuid {
    foreign_company(pool).await;
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'reports.view','own')",
    )
    .bind(FOREIGN)
    .execute(pool)
    .await
    .unwrap();
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO reports_digest_schedule (id,created_by,company_id,person_id,frequency,channel,send_at,created_at)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a2',$2,'daily','email','00:00',now()-interval '3 days')",
    )
    .bind(id)
    .bind(FOREIGN)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_system_build_makes_the_same_digest_as_the_session_build(pool: PgPool) {
    fixture(&pool, "own").await;
    let app = as_app(&pool).await;
    seed(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&app, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(&pool, id).await;
    assert_eq!(
        run_system::<DigestBuildDue>(&app, BuildDueInput::default()).await,
        Ok(1)
    );
    let system: (Uuid, String, String, String, String, String) = sqlx::query_as(
        "SELECT id,counts::text,body,status,period_start::text,period_end::text FROM reports_digest",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    // The session build of the same schedule and period finds it already made.
    assert_eq!(
        run::<DigestBuild>(&ctx(&app, &OWNER_HASH), BuildInput { schedule: id }).await,
        Ok(None)
    );
    // Rebuild by session on a clean table and compare.
    sqlx::query("DELETE FROM reports_digest")
        .execute(&pool)
        .await
        .unwrap();
    let digest = run::<DigestBuild>(&ctx(&app, &OWNER_HASH), BuildInput { schedule: id })
        .await
        .unwrap()
        .unwrap();
    let session: (Uuid, String, String, String, String, String) = sqlx::query_as(
        "SELECT id,counts::text,body,status,period_start::text,period_end::text FROM reports_digest",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(session.0, digest);
    assert_eq!(
        (&system.1, &system.2, &system.3, &system.4, &system.5),
        (&session.1, &session.2, &session.3, &session.4, &session.5)
    );
    assert_eq!(system.3, "queued");
    assert_eq!(digest_counts(&pool, digest).await, (2, 0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn each_company_gets_only_its_own_counts_and_running_twice_makes_one_row(pool: PgPool) {
    fixture(&pool, "own").await;
    let app = as_app(&pool).await;
    let foreign = foreign_schedule(&pool).await;
    seed(&pool).await;
    let own = run::<DigestSchedule>(&ctx(&app, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(&pool, own).await;
    assert_eq!(
        run_system::<DigestBuildDue>(&app, BuildDueInput::default()).await,
        Ok(2)
    );
    assert_eq!(
        run_system::<DigestBuildDue>(&app, BuildDueInput::default()).await,
        Ok(0)
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM reports_digest")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 2);
    let counts = |schedule: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT (counts->>'task.created')::bigint FROM reports_digest WHERE schedule_id=$1",
            )
            .bind(schedule)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(counts(own).await, 2);
    assert_eq!(counts(foreign).await, 5);
    let built: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='digest.built'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(built, 2);
    // One audit entry per run, both by the system.
    let audits: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT actor_kind,actor FROM audit_entry WHERE action='reports.digest_build_due'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        audits,
        [("system".to_owned(), None), ("system".to_owned(), None)]
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_system_build_skips_a_person_who_lost_the_report_grant(pool: PgPool) {
    fixture(&pool, "own").await;
    seed(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(&pool, id).await;
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='reports.view'")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_system::<DigestBuildDue>(&pool, BuildDueInput::default()).await,
        Ok(1)
    );
    let status: String = sqlx::query_scalar("SELECT status FROM reports_digest")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "skipped");
    assert!(deliver::due_digests(&pool, 10).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_system_actions_are_denied_to_a_session_and_refused_while_the_plugin_is_off(
    pool: PgPool,
) {
    fixture(&pool, "all").await;
    seed(&pool).await;
    let id = run::<DigestSchedule>(&ctx(&pool, &OWNER_HASH), schedule(None))
        .await
        .unwrap();
    age(&pool, id).await;
    let digest = queue_whatsapp(&pool, "daily").await;
    let session = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        run::<DigestBuildDue>(&session, BuildDueInput::default()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<DigestMark>(
            &session,
            MarkInput {
                digest,
                outcome: Outcome::Sent
            }
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='reports'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_system::<DigestBuildDue>(&pool, BuildDueInput::default()).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        run_system::<DigestMark>(
            &pool,
            MarkInput {
                digest,
                outcome: Outcome::Sent
            }
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM reports_digest WHERE id<>$1")
        .bind(digest)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    assert_eq!(status_of(&pool, digest).await, "queued");
}

#[test]
fn the_system_inputs_refuse_unknown_fields() {
    assert!(serde_json::from_str::<BuildDueInput>(r#"{"company":"x"}"#).is_err());
    assert!(
        serde_json::from_str::<MarkInput>(
            r#"{"digest":"00000000-0000-0000-0000-000000000001","outcome":"sent","status":"x"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<MarkInput>(
            r#"{"digest":"00000000-0000-0000-0000-000000000001","outcome":"queued"}"#
        )
        .is_err()
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn marking_changes_only_a_queued_digest_and_is_audited_as_the_system(pool: PgPool) {
    fixture(&pool, "own").await;
    let app = as_app(&pool).await;
    seed(&pool).await;
    let (_, digest) = build_for_owner(&pool).await;
    let mark = |outcome| {
        let app = app.clone();
        async move { run_system::<DigestMark>(&app, MarkInput { digest, outcome }).await }
    };
    assert_eq!(mark(Outcome::Failed).await, Ok(()));
    assert_eq!(status_of(&pool, digest).await, "failed");
    // Only a queued digest changes.
    assert_eq!(mark(Outcome::Sent).await, Err(ActionError::NotFound));
    assert_eq!(status_of(&pool, digest).await, "failed");
    let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='digest.sent'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sent, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn stale_digest_is_refused_after_scope_narrows_or_schedule_stops(pool: PgPool) {
    backbone_core::fields::install_test_key();
    fixture(&pool, "team").await;
    events(&pool, MATE, "task.created", 1, 1).await;
    let app = as_app(&pool).await;
    let (id, digest) = build_for_owner_with(&app, &pool).await;
    assert_eq!(digest_counts(&pool, digest).await.0, 1);
    let input = EmailQueueInput {
        digest,
        subject: "Summary".into(),
        body: "Counts".into(),
    };
    sqlx::query(
        "UPDATE person_grant SET scope='own' WHERE person_id=$1 AND capability='reports.view'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_system::<DigestEmailQueue>(&app, input.clone()).await,
        Err(ActionError::Invalid)
    );
    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability='reports.view'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    let mut edit = schedule(None);
    edit.id = Some(id);
    edit.enabled = false;
    run::<DigestSchedule>(&ctx(&app, &OWNER_HASH), edit)
        .await
        .unwrap();
    assert_eq!(
        run_system::<DigestEmailQueue>(&app, input).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(status_of(&pool, digest).await, "queued");
    assert_eq!(outbox_count(&pool).await, 0);
    assert_eq!(
        deliver::deliver_emails(&app, &kit()).await.unwrap().failed,
        1
    );
    assert_eq!(status_of(&pool, digest).await, "failed");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn revoked_reports_view_blocks_queued_whatsapp_before_dispatch(pool: PgPool) {
    fixture(&pool, "own").await;
    whatsapp_on(&pool).await;
    calls::register("whatsapp.digest_send", fake_digest_send).unwrap();
    let digest = queue_whatsapp(&pool, "daily").await;
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='reports.view'")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_system::<DigestWhatsappSend>(&pool, WhatsappInput { digest }).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(status_of(&pool, digest).await, "queued");
}
