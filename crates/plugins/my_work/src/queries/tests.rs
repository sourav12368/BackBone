use super::*;
use backbone_core::actions::Ctx;
use sqlx::PgPool;

const COMPANY_A: Uuid = Uuid::from_u128(0xa1);
const COMPANY_B: Uuid = Uuid::from_u128(0xa2);
const ALICE: Uuid = Uuid::from_u128(0x11);
const BOB: Uuid = Uuid::from_u128(0x12);
const OUTSIDER: Uuid = Uuid::from_u128(0x13);
const FOREIGN: Uuid = Uuid::from_u128(0x21);

static ALICE_HASH: [u8; 32] = [0x11; 32];
static BOB_HASH: [u8; 32] = [0x12; 32];
static OUTSIDER_HASH: [u8; 32] = [0x13; 32];
static FOREIGN_HASH: [u8; 32] = [0x21; 32];

fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

async fn fixture(pool: &PgPool) {
    crate::migrate(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'One', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status) VALUES
          ('00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Alice', 'alice@example.invalid', 'active'),
          ('00000000-0000-0000-0000-000000000012', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Bob', 'bob@example.invalid', 'active'),
          ('00000000-0000-0000-0000-000000000013', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Outsider', 'outsider@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        SELECT gen_random_uuid(), id, id, decode(repeat(right(id::text, 2), 32), 'hex'), now() + interval '1 hour'
        FROM person;
        INSERT INTO plugin_state (id, created_by, plugin, enabled)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', 'my_work', true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_foreign_company(pool: &PgPool) {
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Foreign', 'foreign@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000021', decode(repeat('21', 32), 'hex'), now() + interval '1 hour');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn grant_view(pool: &PgPool, person: Uuid, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, 'my_work.view', $2)",
    )
    .bind(person)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_active(
    pool: &PgPool,
    company_id: Uuid,
    task_id: Uuid,
    revision: i64,
    assignee_id: Uuid,
    due_on: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $1, $5::text::date, NULL)",
    )
    .bind(assignee_id)
    .bind(company_id)
    .bind(task_id)
    .bind(revision)
    .bind(due_on)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_tombstone(
    pool: &PgPool,
    company_id: Uuid,
    created_by: Uuid,
    task_id: Uuid,
    revision: i64,
) {
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, NULL, NULL, now())",
    )
    .bind(created_by)
    .bind(company_id)
    .bind(task_id)
    .bind(revision)
    .execute(pool)
    .await
    .unwrap();
}

async fn as_app(pool: &PgPool) -> PgPool {
    let script = include_str!("../../../../../deploy/init-app.sh");
    let body = script
        .split("<<'SQL'\n")
        .nth(1)
        .and_then(|rest| rest.split("\nSQL\n").next())
        .unwrap();
    let grants: String = body
        .lines()
        .filter(|l| {
            !l.contains("\\getenv") && !l.contains("\\gexec") && !l.contains("ALTER ROLE app")
        })
        .collect::<Vec<_>>()
        .join("\n");
    sqlx::raw_sql(
        "DO $$ BEGIN CREATE ROLE app LOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
        .execute(pool)
        .await
        .unwrap();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

fn task_id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn pages_active_personal_candidates_in_due_order_with_defaults_and_bounds(pool: PgPool) {
    fixture(&pool).await;
    grant_view(&pool, ALICE, "own").await;

    // Empty projection returns an empty page and no cursor.
    let empty = personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(
        empty,
        PersonalCandidatePage {
            items: Vec::new(),
            next_after: None,
        }
    );

    // Seed dated, same-date tie-break, undated, and removed rows.
    let t_early = task_id(40);
    let t_same_high = task_id(20);
    let t_same_low = task_id(10);
    let t_undated_low = task_id(5);
    let t_undated_high = task_id(30);
    let t_removed = task_id(1);

    insert_active(&pool, COMPANY_A, t_early, 2, ALICE, Some("2027-01-01")).await;
    insert_active(&pool, COMPANY_A, t_same_high, 5, ALICE, Some("2027-01-10")).await;
    insert_active(&pool, COMPANY_A, t_same_low, 3, ALICE, Some("2027-01-10")).await;
    insert_active(&pool, COMPANY_A, t_undated_low, 7, ALICE, None).await;
    insert_active(&pool, COMPANY_A, t_undated_high, 9, ALICE, None).await;
    insert_tombstone(&pool, COMPANY_A, ALICE, t_removed, 11).await;

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    let expected = vec![
        PersonalCandidate {
            task_id: t_early,
            revision: 2,
        },
        PersonalCandidate {
            task_id: t_same_low,
            revision: 3,
        },
        PersonalCandidate {
            task_id: t_same_high,
            revision: 5,
        },
        PersonalCandidate {
            task_id: t_undated_low,
            revision: 7,
        },
        PersonalCandidate {
            task_id: t_undated_high,
            revision: 9,
        },
    ];

    // Exact page fit returns next_after = None.
    let exact = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: None,
            limit: Some(5),
        },
    )
    .await
    .unwrap();
    assert_eq!(exact.items, expected);
    assert_eq!(exact.next_after, None);

    // Page across dated -> tie-broken -> undated boundaries with limit = 2.
    let mut collected = Vec::new();
    let mut after = None;
    let mut pages = 0;
    loop {
        let page = personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after,
                limit: Some(2),
            },
        )
        .await
        .unwrap();
        pages += 1;
        collected.extend(page.items);
        if page.next_after.is_none() {
            break;
        }
        after = page.next_after;
    }
    assert_eq!(pages, 3);
    assert_eq!(collected, expected);

    // Default limit is DEFAULT_CANDIDATE_LIMIT (100), and MAX_CANDIDATE_LIMIT (200) is accepted.
    for i in 100..300_u128 {
        insert_active(&pool, COMPANY_A, task_id(i), 1, ALICE, Some("2028-01-01")).await;
    }
    let default_page =
        personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default())
            .await
            .unwrap();
    assert_eq!(default_page.items.len(), DEFAULT_CANDIDATE_LIMIT);
    assert!(default_page.next_after.is_some());

    let max_page = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: None,
            limit: Some(MAX_CANDIDATE_LIMIT),
        },
    )
    .await
    .unwrap();
    assert_eq!(max_page.items.len(), MAX_CANDIDATE_LIMIT);
    assert!(max_page.next_after.is_some());

    let tail_page = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: max_page.next_after,
            limit: Some(MAX_CANDIDATE_LIMIT),
        },
    )
    .await
    .unwrap();
    assert_eq!(tail_page.items.len(), 5);
    assert_eq!(tail_page.next_after, None);

    // Pure read: never emits audit entries or events.
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn handles_removals_reopens_and_cursor_stability_without_id_oracle(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    grant_view(&pool, ALICE, "own").await;

    let t1 = task_id(1);
    let t2 = task_id(2);
    let t3 = task_id(3);
    let t4 = task_id(4);
    let t_tombstone = task_id(5);
    let t_bob = task_id(6);
    let t_foreign = task_id(7);
    let t_missing = task_id(999);

    insert_active(&pool, COMPANY_A, t1, 1, ALICE, Some("2027-01-01")).await;
    insert_active(&pool, COMPANY_A, t2, 1, ALICE, Some("2027-01-02")).await;
    insert_active(&pool, COMPANY_A, t3, 1, ALICE, Some("2027-01-03")).await;
    insert_active(&pool, COMPANY_A, t4, 1, ALICE, None).await;
    insert_tombstone(&pool, COMPANY_A, ALICE, t_tombstone, 4).await;
    insert_active(&pool, COMPANY_A, t_bob, 2, BOB, Some("2027-01-02")).await;
    insert_active(&pool, COMPANY_B, t_foreign, 8, FOREIGN, Some("2027-01-02")).await;

    let page1 = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.items,
        vec![
            PersonalCandidate {
                task_id: t1,
                revision: 1,
            },
            PersonalCandidate {
                task_id: t2,
                revision: 1,
            },
        ]
    );
    assert!(page1.next_after.is_some());

    // Remove the cursor anchor row t2 between pages; page 2 still resumes cleanly at t3, t4.
    sqlx::query(
        "UPDATE my_work_task_projection
         SET revision = 2, assignee_id = NULL, due_on = NULL, removed_at = now(), updated_at = now()
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(t2)
    .execute(&pool)
    .await
    .unwrap();

    let page2 = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: page1.next_after,
            limit: Some(10),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2.items,
        vec![
            PersonalCandidate {
                task_id: t3,
                revision: 1,
            },
            PersonalCandidate {
                task_id: t4,
                revision: 1,
            },
        ]
    );
    assert_eq!(page2.next_after, None);

    // Reopening a tombstone brings it back into personal candidates at the new revision.
    sqlx::query(
        "UPDATE my_work_task_projection
         SET revision = 5, assignee_id = $3, due_on = '2027-01-04'::date, removed_at = NULL, updated_at = now()
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(t_tombstone)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();

    let reopened = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: page1.next_after,
            limit: Some(10),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        reopened.items,
        vec![
            PersonalCandidate {
                task_id: t3,
                revision: 1,
            },
            PersonalCandidate {
                task_id: t_tombstone,
                revision: 5,
            },
            PersonalCandidate {
                task_id: t4,
                revision: 1,
            },
        ]
    );

    // No hidden ID oracle: cursors naming missing, foreign, other-assignee, or removed tasks
    // with the same keyset position all produce identical results (never NotFound/Denied).
    let due_probe = Some(LocalDate::parse("2027-01-02").unwrap());
    let expected_after_probe = vec![
        PersonalCandidate {
            task_id: t3,
            revision: 1,
        },
        PersonalCandidate {
            task_id: t_tombstone,
            revision: 5,
        },
        PersonalCandidate {
            task_id: t4,
            revision: 1,
        },
    ];
    for probe in [t_missing, t_foreign, t_bob, t2] {
        let res = personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: Some(PersonalCandidateCursor {
                    due_on: due_probe,
                    task_id: probe,
                }),
                limit: Some(10),
            },
        )
        .await
        .unwrap();
        assert_eq!(res.items, expected_after_probe);
    }

    // Same no-oracle invariant when cursor has due_on = None.
    for probe in [t_missing, t_foreign, t_bob, t2] {
        let res = personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: Some(PersonalCandidateCursor {
                    due_on: None,
                    task_id: probe,
                }),
                limit: Some(10),
            },
        )
        .await
        .unwrap();
        let expected_undated: Vec<PersonalCandidate> = if t4 > probe {
            vec![PersonalCandidate {
                task_id: t4,
                revision: 1,
            }]
        } else {
            Vec::new()
        };
        assert_eq!(res.items, expected_undated);
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn enforces_live_session_role_revocation_between_pages_plugin_state_and_limits(pool: PgPool) {
    fixture(&pool).await;

    let t1 = task_id(1);
    let t2 = task_id(2);
    insert_active(&pool, COMPANY_A, t1, 1, ALICE, Some("2027-01-01")).await;
    insert_active(&pool, COMPANY_A, t2, 1, ALICE, Some("2027-01-02")).await;
    insert_active(&pool, COMPANY_A, task_id(3), 1, BOB, Some("2027-01-01")).await;

    // Only having my_work.duties (without my_work.view) is refused.
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, 'my_work.duties', 'all')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &OUTSIDER_HASH),
            PersonalCandidateQuery::default(),
        )
        .await,
        Err(ActionError::Denied)
    );

    // Role grant enables page 1, then role_deny revokes page 2 immediately.
    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Staff', false)",
    )
    .bind(role_id)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id, created_by, role_id, capability, scope)
         VALUES ($1, $2, $3, 'my_work.view', 'own')",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();

    let page1 = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.items,
        vec![PersonalCandidate {
            task_id: t1,
            revision: 1,
        }]
    );
    assert!(page1.next_after.is_some());

    sqlx::query(
        "INSERT INTO role_deny (id, created_by, role_id, capability, source)
         VALUES ($1, $2, $3, 'my_work.view', 'owner_switch')",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: page1.next_after,
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Restoring access by removing role_deny works; removing person_role denies again.
    sqlx::query("DELETE FROM role_deny WHERE role_id = $1")
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    let page2 = personal_candidates(
        &ctx(&pool, &ALICE_HASH),
        PersonalCandidateQuery {
            after: page1.next_after,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2.items,
        vec![PersonalCandidate {
            task_id: t2,
            revision: 1,
        }]
    );

    // Removing the role assignment itself between pages also revokes page 2 immediately.
    sqlx::query("DELETE FROM person_role WHERE person_id = $1 AND role_id = $2")
        .bind(ALICE)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: page1.next_after,
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Even with 'all' scope, personal_candidates returns only caller's own assigned rows.
    grant_view(&pool, ALICE, "all").await;
    let all_scope =
        personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default())
            .await
            .unwrap();
    assert_eq!(all_scope.items.len(), 2);

    // Unknown, expired, inactive, and anonymized callers are all denied.
    static UNKNOWN_HASH: [u8; 32] = [0xf1; 32];
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &UNKNOWN_HASH),
            PersonalCandidateQuery::default(),
        )
        .await,
        Err(ActionError::Denied)
    );

    static EXPIRED_HASH: [u8; 32] = [0xf2; 32];
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES (gen_random_uuid(), $1, $1, $2, now() - interval '1 minute')",
    )
    .bind(ALICE)
    .bind(&EXPIRED_HASH[..])
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &EXPIRED_HASH),
            PersonalCandidateQuery::default(),
        )
        .await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE person SET status = 'inactive', anonymized_at = now() WHERE id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE person SET status = 'active', anonymized_at = NULL WHERE id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();

    // Disabling the plugin refuses both initial and subsequent pages.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: page1.next_after,
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::PluginDisabled)
    );

    // Invalid limits and nil cursor UUIDs are refused as Invalid.
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: None,
                limit: Some(0),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: None,
                limit: Some(MAX_CANDIDATE_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        personal_candidates(
            &ctx(&pool, &ALICE_HASH),
            PersonalCandidateQuery {
                after: Some(PersonalCandidateCursor {
                    due_on: None,
                    task_id: Uuid::nil(),
                }),
                limit: Some(10),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    // Unknown query fields and invalid cursor dates are rejected at deserialization.
    use serde::Deserialize;
    use serde::de::value::MapDeserializer;
    let unknown_field = MapDeserializer::<_, serde::de::value::Error>::new(
        [("limit", 10_usize), ("extra", 1_usize)].into_iter(),
    );
    assert!(PersonalCandidateQuery::deserialize(unknown_field).is_err());

    let bad_date = MapDeserializer::<_, serde::de::value::Error>::new(
        [
            ("due_on", "2027-02-30"),
            ("task_id", "00000000-0000-0000-0000-000000000001"),
        ]
        .into_iter(),
    );
    assert!(PersonalCandidateCursor::deserialize(bad_date).is_err());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn isolates_company_and_assignee_and_runs_under_deployed_app_grants(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    grant_view(&pool, ALICE, "all").await;
    grant_view(&pool, BOB, "own").await;
    grant_view(&pool, FOREIGN, "all").await;

    let a1 = task_id(1);
    let a2 = task_id(2);
    let a3 = task_id(3);
    let b1 = task_id(4);
    let f1 = task_id(5);

    insert_active(&pool, COMPANY_A, a1, 1, ALICE, Some("2027-01-01")).await;
    insert_active(&pool, COMPANY_A, a2, 4, ALICE, Some("2027-01-02")).await;
    insert_active(&pool, COMPANY_A, a3, 2, ALICE, None).await;
    insert_active(&pool, COMPANY_A, b1, 9, BOB, Some("2027-01-01")).await;
    insert_active(&pool, COMPANY_B, f1, 7, FOREIGN, Some("2027-01-01")).await;
    insert_tombstone(&pool, COMPANY_A, ALICE, task_id(6), 12).await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    // Multi-page read under deployed `app` role returns only Alice's active company A rows.
    let p1 = personal_candidates(
        &app_alice,
        PersonalCandidateQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        p1.items,
        vec![
            PersonalCandidate {
                task_id: a1,
                revision: 1,
            },
            PersonalCandidate {
                task_id: a2,
                revision: 4,
            },
        ]
    );
    assert!(p1.next_after.is_some());

    let p2 = personal_candidates(
        &app_alice,
        PersonalCandidateQuery {
            after: p1.next_after,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        p2.items,
        vec![PersonalCandidate {
            task_id: a3,
            revision: 2,
        }]
    );
    assert_eq!(p2.next_after, None);

    // Bob and Foreign each see strictly their own company/assignee rows.
    let bob_page = personal_candidates(&app_bob, PersonalCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(
        bob_page.items,
        vec![PersonalCandidate {
            task_id: b1,
            revision: 9,
        }]
    );

    let foreign_page = personal_candidates(&app_foreign, PersonalCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(
        foreign_page.items,
        vec![PersonalCandidate {
            task_id: f1,
            revision: 7,
        }]
    );

    // Removing Bob's grant takes effect immediately under app role.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'my_work.view'")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_candidates(&app_bob, PersonalCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );
}
