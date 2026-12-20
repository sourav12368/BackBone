use super::super::{
    Action, ActionError, ActionEvent, AuthorityKind, Ctx, Event, EventPayload, EventPayloadError,
    Scope, Tx, run,
};
use super::{ACTOR, TARGET, as_app, counts, fixture, grant};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const TASK_ID: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_1001);
const OTHER_TASK_ID: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_1002);
const FOREIGN_COMPANY: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_2001);
const FOREIGN_TASK_ID: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_2002);
const THIRD_PERSON: Uuid = Uuid::from_u128(3);

#[derive(Deserialize)]
struct TaskUpdateInput {
    task_id: Uuid,
    title: String,
    #[serde(default)]
    override_company: Option<Uuid>,
    #[serde(default)]
    non_task_kind: bool,
    #[serde(default)]
    override_subject: Option<Uuid>,
    #[serde(default)]
    empty_payload: bool,
    #[serde(default)]
    fail_after_write: bool,
}

impl super::super::Validate for TaskUpdateInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.task_id.is_nil() || self.title.trim().is_empty() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct TestTaskUpdate;

impl Action for TestTaskUpdate {
    const NAME: &'static str = "projects.task_update_test";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = TaskUpdateInput;
    type Output = i64;

    async fn authorize(
        access: &super::super::Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company_id = access.company_id(tx).await?;
        let row: Option<(Uuid, Uuid)> =
            sqlx::query_as("SELECT company_id, owner_id FROM test_task WHERE id=$1 FOR UPDATE")
                .bind(input.task_id)
                .fetch_optional(&mut **tx)
                .await?;
        let Some((task_company, owner_id)) = row else {
            return Err(ActionError::Denied);
        };
        if task_company != company_id {
            return Err(ActionError::Denied);
        }
        if !access.covers(owner_id, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        _: &super::super::Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(i64, Vec<Event>), ActionError> {
        unreachable!("TestTaskUpdate uses execute_events")
    }

    async fn execute_events(
        access: &super::super::Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(i64, Vec<ActionEvent>), ActionError> {
        let company_id = access.company_id(tx).await?;
        let revision: i64 = sqlx::query_scalar(
            "UPDATE test_task
             SET title=$1, revision=revision+1
             WHERE id=$2 AND company_id=$3
             RETURNING revision",
        )
        .bind(&input.title)
        .bind(input.task_id)
        .bind(company_id)
        .fetch_one(&mut **tx)
        .await?;

        if input.fail_after_write {
            return Err(ActionError::Conflict);
        }

        let kind = if input.non_task_kind {
            "person.invited"
        } else {
            "task.updated"
        };
        let subject = input.override_subject.unwrap_or(input.task_id);
        let event = if input.empty_payload {
            ActionEvent::empty(kind, subject)
        } else {
            let payload_company = input.override_company.unwrap_or(company_id);
            ActionEvent::with_payload(
                kind,
                subject,
                EventPayload::task_v1(payload_company, revision)?,
            )
        };
        Ok((revision, vec![event]))
    }
}

async fn setup_task_fixture(pool: &PgPool) -> Uuid {
    fixture(pool).await;
    sqlx::raw_sql(
        r#"
        CREATE TABLE test_task (
            id uuid PRIMARY KEY,
            company_id uuid NOT NULL REFERENCES company,
            owner_id uuid NOT NULL REFERENCES person,
            title text NOT NULL,
            revision bigint NOT NULL DEFAULT 0
        );
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','my_work',true),
               (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','projects',true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    let company_id: Uuid = sqlx::query_scalar("SELECT company_id FROM person WHERE id=$1")
        .bind(ACTOR)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO test_task (id,company_id,owner_id,title,revision)
         VALUES ($1,$2,$3,'Initial own task',0),
                ($4,$2,$5,'Teammate task',0)",
    )
    .bind(TASK_ID)
    .bind(company_id)
    .bind(ACTOR)
    .bind(OTHER_TASK_ID)
    .bind(TARGET)
    .execute(pool)
    .await
    .unwrap();
    company_id
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn task_events_derive_company_and_monotonic_revision_and_audit_once(pool: PgPool) {
    let company_id = setup_task_fixture(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'projects.edit','own' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();

    let ctx = Ctx {
        pool: &pool,
        session_hash: &[1; 32],
    };

    for expected_rev in 1..=3 {
        let rev = run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: format!("Sensitive Task Title #{expected_rev} for Alice"),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(rev, expected_rev);
    }

    let events: Vec<(Uuid, String, Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT created_by, kind, subject, payload
         FROM event
         WHERE subject=$1
         ORDER BY created_at, id",
    )
    .bind(TASK_ID)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(events.len(), 3);
    for (idx, (created_by, kind, subject, raw_payload)) in events.iter().enumerate() {
        let expected_rev = (idx + 1) as i64;
        assert_eq!(*created_by, ACTOR);
        assert_eq!(kind, "task.updated");
        assert_eq!(*subject, TASK_ID);
        let decoded =
            EventPayload::decode_for_company(kind, *subject, company_id, raw_payload).unwrap();
        assert_eq!(
            decoded,
            EventPayload::task_v1(company_id, expected_rev).unwrap()
        );
        let raw_text = raw_payload.to_string();
        assert!(!raw_text.contains("Sensitive Task Title"));
        assert!(!raw_text.contains("Alice"));
    }

    #[derive(sqlx::FromRow)]
    struct AuditRow {
        actor: Uuid,
        action: String,
        subject: Uuid,
        before: Option<serde_json::Value>,
        after: Option<serde_json::Value>,
    }
    let audits: Vec<AuditRow> = sqlx::query_as(
        "SELECT actor, action, subject, before, after
         FROM audit_entry
         WHERE action='projects.task_update_test'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audits.len(), 3);
    for row in audits {
        assert_eq!(row.actor, ACTOR);
        assert_eq!(row.action, "projects.task_update_test");
        assert_eq!(row.subject, TASK_ID);
        assert!(row.before.is_none());
        assert!(row.after.is_none());
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn permission_scope_and_foreign_company_refusals_write_nothing(pool: PgPool) {
    let company_id = setup_task_fixture(&pool).await;
    // Allow foreign task row in a second company for cross-company test.
    sqlx::raw_sql(
        "DROP INDEX company_single_install;
         INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ('00000000-0000-7000-8000-000000002001','00000000-0000-0000-0000-000000000003','Foreign Co','UTC','GBP',1,'GB');
         INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ('00000000-0000-0000-0000-000000000003','00000000-0000-7000-8000-000000002001','00000000-0000-0000-0000-000000000003','Foreign','3@example.invalid','active');",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO test_task (id,company_id,owner_id,title,revision)
         VALUES ($1,$2,$3,'Foreign task',0)",
    )
    .bind(FOREIGN_TASK_ID)
    .bind(FOREIGN_COMPANY)
    .bind(THIRD_PERSON)
    .execute(&pool)
    .await
    .unwrap();

    let ctx = Ctx {
        pool: &pool,
        session_hash: &[1; 32],
    };

    // 1. Missing grant -> Denied, no writes/events/audits.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Denied without grant".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // 2. Grant Own scope -> cannot touch teammate's task; Team scope -> can touch teammate's task.
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'projects.edit','own' FROM role;",
    )
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: OTHER_TASK_ID,
                title: "Denied under own scope".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // 3. Grant All scope -> foreign company task still refused!
    sqlx::raw_sql("UPDATE role_grant SET scope='all'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: FOREIGN_TASK_ID,
                title: "Foreign refused".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    let (_, _, event_count, audit_count) = counts(&pool).await;
    assert_eq!((event_count, audit_count), (0, 0));
    let untouched: Vec<(String, i64)> =
        sqlx::query_as("SELECT title, revision FROM test_task ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        untouched,
        vec![
            ("Initial own task".into(), 0),
            ("Teammate task".into(), 0),
            ("Foreign task".into(), 0),
        ]
    );

    // Team scope allows teammate's task in the same company.
    sqlx::raw_sql(
        "UPDATE role_grant SET scope='team';
         INSERT INTO team (id,created_by,name,manager_id)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','Ops','00000000-0000-0000-0000-000000000001');
         INSERT INTO team_member (id,created_by,team_id,person_id)
         SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',id,'00000000-0000-0000-0000-000000000002' FROM team;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rev = run::<TestTaskUpdate>(
        &ctx,
        TaskUpdateInput {
            task_id: OTHER_TASK_ID,
            title: "Team allowed".into(),
            override_company: None,
            non_task_kind: false,
            override_subject: None,
            empty_payload: false,
            fail_after_write: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(rev, 1);
    let stored_payload: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM event WHERE subject=$1")
            .bind(OTHER_TASK_ID)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        EventPayload::decode_for_company(
            "task.updated",
            OTHER_TASK_ID,
            company_id,
            &stored_payload
        )
        .unwrap(),
        EventPayload::task_v1(company_id, 1).unwrap()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn action_errors_and_runner_payload_rejections_roll_back_cleanly(pool: PgPool) {
    setup_task_fixture(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'projects.edit','all' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();
    let ctx = Ctx {
        pool: &pool,
        session_hash: &[1; 32],
    };

    // Action returns an error after updating test_task -> rollback.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Rolled back failure".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: true,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );

    // Runner rejects foreign company ID in payload -> rollback.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Rolled back foreign company".into(),
                override_company: Some(FOREIGN_COMPANY),
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Runner rejects non-task kind carrying a Task payload -> rollback.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Rolled back bad kind".into(),
                override_company: None,
                non_task_kind: true,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    // Runner rejects nil subject -> rollback.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Rolled back nil subject".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: Some(Uuid::nil()),
                empty_payload: false,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    // Runner rejects task kind emitted with Empty payload -> rollback.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Rolled back empty task payload".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: true,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    let (title, revision): (String, i64) =
        sqlx::query_as("SELECT title, revision FROM test_task WHERE id=$1")
            .bind(TASK_ID)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(title, "Initial own task");
    assert_eq!(revision, 0);
    let (_, _, event_count, audit_count) = counts(&pool).await;
    assert_eq!((event_count, audit_count), (0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn concurrent_task_updates_serialize_under_row_lock_with_monotonic_revisions(pool: PgPool) {
    let company_id = setup_task_fixture(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'projects.edit','all' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();
    let ctx_a = Ctx {
        pool: &pool,
        session_hash: &[1; 32],
    };
    let ctx_b = Ctx {
        pool: &pool,
        session_hash: &[1; 32],
    };

    let (res_a, res_b) = tokio::join!(
        run::<TestTaskUpdate>(
            &ctx_a,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Concurrent A".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            }
        ),
        run::<TestTaskUpdate>(
            &ctx_b,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Concurrent B".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: false,
                fail_after_write: false,
            }
        )
    );
    let mut revs = vec![res_a.unwrap(), res_b.unwrap()];
    revs.sort_unstable();
    assert_eq!(revs, vec![1, 2]);

    let payloads: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT payload FROM event WHERE subject=$1")
            .bind(TASK_ID)
            .fetch_all(&pool)
            .await
            .unwrap();
    let mut decoded_revs: Vec<i64> = payloads
        .iter()
        .map(
            |p| match EventPayload::decode_for_company("task.updated", TASK_ID, company_id, p) {
                Ok(EventPayload::Task(t)) => t.revision(),
                other => panic!("unexpected payload: {other:?}"),
            },
        )
        .collect();
    decoded_revs.sort_unstable();
    assert_eq!(decoded_revs, vec![1, 2]);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn legacy_empty_events_stay_readable_and_bad_stored_payloads_are_rejected(pool: PgPool) {
    let company_id = setup_task_fixture(&pool).await;
    let e1 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_3001);
    let e2 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_3002);
    let e3 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_3003);
    let e4 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_3004);
    let e5 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_3005);
    let e6 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_3006);
    sqlx::query(
        "INSERT INTO event (id,created_by,kind,subject,payload)
         VALUES
            ($7,$1,'company.installed',$2,'{}'::jsonb),
            ($8,$1,'task.created',$3,'{}'::jsonb),
            ($9,$1,'task.updated',$3,$4),
            ($10,$1,'task.updated',$3,$5),
            ($11,$1,'person.invited',$3,$6),
            ($12,$1,'task.updated',$3,$13)",
    )
    .bind(ACTOR)
    .bind(company_id)
    .bind(TASK_ID)
    .bind(json!({"version": 1, "company_id": company_id, "revision": 1, "title": "Leak"}))
    .bind(json!({"version": 2, "company_id": company_id, "revision": 1}))
    .bind(json!({"version": 1, "company_id": company_id, "revision": 1}))
    .bind(e1)
    .bind(e2)
    .bind(e3)
    .bind(e4)
    .bind(e5)
    .bind(e6)
    .bind(json!({"name": "Alice"}))
    .execute(&pool)
    .await
    .unwrap();

    let rows: Vec<(String, Uuid, serde_json::Value)> =
        sqlx::query_as("SELECT kind, subject, payload FROM event ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(
        EventPayload::decode(&rows[0].0, rows[0].1, &rows[0].2),
        Ok(EventPayload::Empty)
    );
    assert_eq!(
        EventPayload::decode(&rows[1].0, rows[1].1, &rows[1].2),
        Ok(EventPayload::Empty)
    );
    assert_eq!(
        EventPayload::decode(&rows[2].0, rows[2].1, &rows[2].2),
        Err(EventPayloadError::InvalidShape)
    );
    assert_eq!(
        EventPayload::decode(&rows[3].0, rows[3].1, &rows[3].2),
        Err(EventPayloadError::UnknownVersion(2))
    );
    assert_eq!(
        EventPayload::decode(&rows[4].0, rows[4].1, &rows[4].2),
        Err(EventPayloadError::InconsistentKind)
    );
    assert_eq!(
        EventPayload::decode(&rows[5].0, rows[5].1, &rows[5].2),
        Err(EventPayloadError::InvalidShape)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn legacy_empty_events_keep_working_under_deployed_app_grants(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool).await;
    let app = as_app(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    let invited = run::<super::super::people::Invite>(
        &ctx,
        super::super::people::InviteInput {
            name: "Grace".into(),
            email: "grace@example.invalid".into(),
        },
    )
    .await
    .unwrap();

    let (kind, payload_text): (String, String) =
        sqlx::query_as("SELECT kind, payload::text FROM event WHERE subject=$1")
            .bind(invited)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kind, "person.invited");
    assert_eq!(payload_text, "{}");

    assert!(
        sqlx::query("UPDATE event SET kind='tampered' WHERE subject=$1")
            .bind(invited)
            .execute(&app)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM event WHERE subject=$1")
            .bind(invited)
            .execute(&app)
            .await
            .is_err()
    );
}

#[derive(Deserialize)]
enum LegacyTaskKind {
    Created,
    Updated,
    Moved,
}

#[derive(Deserialize)]
struct LegacyTaskEventInput {
    task_id: Uuid,
    kind: LegacyTaskKind,
}

impl super::super::Validate for LegacyTaskEventInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.task_id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct LegacyTaskEventAction;

impl Action for LegacyTaskEventAction {
    const NAME: &'static str = "projects.task_legacy_test";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = LegacyTaskEventInput;
    type Output = ();

    async fn authorize(
        access: &super::super::Access,
        _: &Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }

    async fn execute(
        _: &super::super::Access,
        input: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let kind = match input.kind {
            LegacyTaskKind::Created => "task.created",
            LegacyTaskKind::Updated => "task.updated",
            LegacyTaskKind::Moved => "task.moved",
        };
        Ok((
            (),
            vec![Event {
                kind,
                subject: input.task_id,
            }],
        ))
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn legacy_execute_task_events_stay_empty_while_explicit_empty_task_events_reject(
    pool: PgPool,
) {
    setup_task_fixture(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'projects.edit','all' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();
    let ctx = Ctx {
        pool: &pool,
        session_hash: &[1; 32],
    };

    for kind in [
        LegacyTaskKind::Created,
        LegacyTaskKind::Updated,
        LegacyTaskKind::Moved,
    ] {
        run::<LegacyTaskEventAction>(
            &ctx,
            LegacyTaskEventInput {
                task_id: TASK_ID,
                kind,
            },
        )
        .await
        .unwrap();
    }

    let rows: Vec<(String, Uuid, serde_json::Value)> =
        sqlx::query_as("SELECT kind, subject, payload FROM event WHERE subject=$1 ORDER BY id")
            .bind(TASK_ID)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    for (idx, kind) in ["task.created", "task.updated", "task.moved"]
        .iter()
        .enumerate()
    {
        assert_eq!(rows[idx].0, *kind);
        assert_eq!(rows[idx].1, TASK_ID);
        assert_eq!(rows[idx].2, json!({}));
        assert_eq!(
            EventPayload::decode(&rows[idx].0, rows[idx].1, &rows[idx].2),
            Ok(EventPayload::Empty)
        );
    }

    // Explicit ActionEvent::empty for task kinds through execute_events still rejects and rolls back.
    assert_eq!(
        run::<TestTaskUpdate>(
            &ctx,
            TaskUpdateInput {
                task_id: TASK_ID,
                title: "Must roll back explicit empty".into(),
                override_company: None,
                non_task_kind: false,
                override_subject: None,
                empty_payload: true,
                fail_after_write: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let (title, revision): (String, i64) =
        sqlx::query_as("SELECT title, revision FROM test_task WHERE id=$1")
            .bind(TASK_ID)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(title, "Initial own task");
    assert_eq!(revision, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn structured_task_payload_inserts_succeed_under_deployed_app_grants(pool: PgPool) {
    let company_id = setup_task_fixture(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'projects.edit','all' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();
    let app = as_app(&pool).await;
    sqlx::raw_sql("GRANT SELECT, UPDATE ON test_task TO app;")
        .execute(&pool)
        .await
        .unwrap();
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    let rev = run::<TestTaskUpdate>(
        &ctx,
        TaskUpdateInput {
            task_id: TASK_ID,
            title: "App-role structured event".into(),
            override_company: None,
            non_task_kind: false,
            override_subject: None,
            empty_payload: false,
            fail_after_write: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(rev, 1);

    let (kind, payload): (String, serde_json::Value) =
        sqlx::query_as("SELECT kind, payload FROM event WHERE subject=$1")
            .bind(TASK_ID)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kind, "task.updated");
    assert_eq!(
        EventPayload::decode_for_company(&kind, TASK_ID, company_id, &payload),
        Ok(EventPayload::task_v1(company_id, 1).unwrap())
    );
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry
         WHERE action='projects.task_update_test' AND subject=$1
           AND before IS NULL AND after IS NULL",
    )
    .bind(TASK_ID)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_count, 1);

    // Deployed app role can insert event.payload but cannot read payloads or rewrite/remove events.
    for forbidden in [
        "SELECT payload FROM event",
        "UPDATE event SET payload='{}'::jsonb",
        "UPDATE event SET kind='tampered'",
        "DELETE FROM event",
        "TRUNCATE event",
    ] {
        assert!(
            sqlx::query(forbidden).execute(&app).await.is_err(),
            "expected deployed app role to be denied: {forbidden}"
        );
    }
}
