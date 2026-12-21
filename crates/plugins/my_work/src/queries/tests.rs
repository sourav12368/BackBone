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

    // Empty projection returns an empty page, no cursor, and the company's DateWindows.
    let expected_today: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    let expected_windows = DateWindows::parse(&expected_today, 1).unwrap();
    let empty = personal_candidates(&ctx(&pool, &ALICE_HASH), PersonalCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(
        empty,
        PersonalCandidatePage {
            items: Vec::new(),
            next_after: None,
            windows: expected_windows,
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

    // Valid typed query control succeeds, while unknown query fields (including
    // client-supplied time or company) and invalid cursor dates are rejected with
    // the offending field named in the error.
    use serde::Deserialize;
    use serde::de::IntoDeserializer;
    use serde::de::value::MapDeserializer;

    #[derive(Clone)]
    enum QueryVal {
        OptUsize(Option<usize>),
        Text(&'static str),
    }

    impl<'de> IntoDeserializer<'de, serde::de::value::Error> for QueryVal {
        type Deserializer = Self;

        fn into_deserializer(self) -> Self::Deserializer {
            self
        }
    }

    impl<'de> serde::Deserializer<'de> for QueryVal {
        type Error = serde::de::value::Error;

        fn deserialize_any<V: serde::de::Visitor<'de>>(
            self,
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            match self {
                Self::OptUsize(Some(v)) => visitor.visit_some(v.into_deserializer()),
                Self::OptUsize(None) => visitor.visit_none(),
                Self::Text(s) => visitor.visit_str(s),
            }
        }

        fn deserialize_option<V: serde::de::Visitor<'de>>(
            self,
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            self.deserialize_any(visitor)
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf unit unit_struct newtype_struct seq tuple tuple_struct
            map struct enum identifier ignored_any
        }
    }

    let valid_query = MapDeserializer::<_, serde::de::value::Error>::new(
        [("limit", QueryVal::OptUsize(Some(10)))].into_iter(),
    );
    assert_eq!(
        PersonalCandidateQuery::deserialize(valid_query).unwrap(),
        PersonalCandidateQuery {
            after: None,
            limit: Some(10),
        }
    );
    for rejected_field in ["extra", "today", "timezone", "week_start", "company_id"] {
        let unknown_only = MapDeserializer::<_, serde::de::value::Error>::new(
            [(rejected_field, "override")].into_iter(),
        );
        let err_only = PersonalCandidateQuery::deserialize(unknown_only).unwrap_err();
        assert!(
            err_only
                .to_string()
                .contains(&format!("unknown field `{rejected_field}`")),
            "{rejected_field}: {err_only}"
        );

        let with_valid_limit = MapDeserializer::<_, serde::de::value::Error>::new(
            [
                ("limit", QueryVal::OptUsize(Some(10))),
                (rejected_field, QueryVal::Text("override")),
            ]
            .into_iter(),
        );
        let err_with_limit = PersonalCandidateQuery::deserialize(with_valid_limit).unwrap_err();
        assert!(
            err_with_limit
                .to_string()
                .contains(&format!("unknown field `{rejected_field}`")),
            "{rejected_field}: {err_with_limit}"
        );
    }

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

#[sqlx::test(migrations = "../../../migrations/core")]
async fn derives_company_local_windows_across_two_timezones_week_starts_and_revoked_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;

    // Configure two distinct UK/EU company timezones and ISO week starts.
    sqlx::query("UPDATE company SET timezone = 'Atlantic/Azores', week_start = 7 WHERE id = $1")
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE company SET timezone = 'Asia/Nicosia', week_start = 3 WHERE id = $1")
        .bind(COMPANY_B)
        .execute(&pool)
        .await
        .unwrap();

    // Grant Alice via role and Foreign via direct person_grant.
    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Worker', false)",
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
    grant_view(&pool, FOREIGN, "own").await;

    let app = as_app(&pool).await;
    // Also verify a conflicting Postgres session timezone (UTC+14) never leaks into windows.
    let app_kiritimati = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(&mut *conn).await?;
                sqlx::query("SET TIME ZONE 'Pacific/Kiritimati'")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let app_alice = ctx(&app_kiritimati, &ALICE_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    let expected_a_today_str: String = sqlx::query_scalar(
        "SELECT to_char((now() AT TIME ZONE 'Atlantic/Azores')::date, 'YYYY-MM-DD')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let expected_b_today_str: String = sqlx::query_scalar(
        "SELECT to_char((now() AT TIME ZONE 'Asia/Nicosia')::date, 'YYYY-MM-DD')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let expected_a_windows = DateWindows::parse(&expected_a_today_str, 7).unwrap();
    let expected_b_windows = DateWindows::parse(&expected_b_today_str, 3).unwrap();

    let t_a = task_id(501);
    let t_b = task_id(502);
    insert_active(&pool, COMPANY_A, t_a, 1, ALICE, Some(&expected_a_today_str)).await;
    insert_active(
        &pool,
        COMPANY_B,
        t_b,
        1,
        FOREIGN,
        Some(&expected_b_today_str),
    )
    .await;

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    let page_a = personal_candidates(&app_alice, PersonalCandidateQuery::default())
        .await
        .unwrap();
    let page_b = personal_candidates(&app_foreign, PersonalCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(page_a.windows, expected_a_windows);
    assert_eq!(page_b.windows, expected_b_windows);
    assert_eq!(page_a.windows.week_start(), 7);
    assert_eq!(page_b.windows.week_start(), 3);
    assert_eq!(
        page_a.items,
        vec![PersonalCandidate {
            task_id: t_a,
            revision: 1,
        }]
    );
    assert_eq!(
        page_b.items,
        vec![PersonalCandidate {
            task_id: t_b,
            revision: 1,
        }]
    );

    // Grouping via page_a.group_due_windows classifies company A's today as Today,
    // and yesterday (one day before company A's today) as Overdue.
    let azores_today = page_a.windows.today();
    let azores_yesterday = LocalDate::parse(
        &sqlx::query_scalar::<_, String>(
            "SELECT to_char(((now() AT TIME ZONE 'Atlantic/Azores')::date - 1), 'YYYY-MM-DD')",
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
    )
    .unwrap();
    let grouped_a = page_a.group_due_windows([
        DueKey {
            due_on: Some(azores_today),
            completed: false,
            tie: t_a,
        },
        DueKey {
            due_on: Some(azores_yesterday),
            completed: false,
            tie: t_b,
        },
    ]);
    assert_eq!(
        grouped_a,
        DueWindowGroups {
            overdue: vec![DueKey {
                due_on: Some(azores_yesterday),
                completed: false,
                tie: t_b,
            }],
            today: vec![DueKey {
                due_on: Some(azores_today),
                completed: false,
                tie: t_a,
            }],
            this_week: Vec::new(),
            this_month: Vec::new(),
        }
    );

    // Grouping via page_b.group_due_windows uses company B's own windows.
    let nicosia_today = page_b.windows.today();
    let grouped_b = page_b.group_due_windows([DueKey {
        due_on: Some(nicosia_today),
        completed: false,
        tie: t_b,
    }]);
    assert_eq!(
        grouped_b.today,
        vec![DueKey {
            due_on: Some(nicosia_today),
            completed: false,
            tie: t_b,
        }]
    );

    // Across two timezone dates (2026-12-21 vs 2026-12-22), the same due date
    // 2026-12-21 is Today in the earlier timezone and Overdue in the later one.
    let tz_early = DateWindows::parse("2026-12-21", 7).unwrap();
    let tz_late = DateWindows::parse("2026-12-22", 3).unwrap();
    let shared_item = DueKey {
        due_on: Some(LocalDate::parse("2026-12-21").unwrap()),
        completed: false,
        tie: t_a,
    };
    assert_eq!(
        group_due_windows(tz_early, [shared_item]).today,
        vec![shared_item]
    );
    assert_eq!(
        group_due_windows(tz_late, [shared_item]).overdue,
        vec![shared_item]
    );

    // Role deny revokes Alice's access (refuses both candidates and windows).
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
        personal_candidates(&app_alice, PersonalCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Direct person_grant revocation refuses Foreign's access under deployed `app` role.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'my_work.view'")
        .bind(FOREIGN)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_candidates(&app_foreign, PersonalCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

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

#[test]
fn groups_visibility_checked_due_dates_into_active_windows_across_iso_week_and_calendar_boundaries()
{
    fn d(text: &str) -> LocalDate {
        LocalDate::parse(text).unwrap()
    }
    fn item(due: Option<&str>, completed: bool, n: u128) -> DueKey<Uuid> {
        DueKey {
            due_on: due.map(d),
            completed,
            tie: task_id(n),
        }
    }

    // Empty input produces empty groups.
    let mon_windows = DateWindows::parse("2026-12-21", 1).unwrap();
    assert_eq!(
        group_due_windows::<Uuid>(mon_windows, []),
        DueWindowGroups::default()
    );

    // Monday start (1) on Monday 2026-12-21:
    // week = 2026-12-21..=2026-12-27, month remainder = 2026-12-28..=2026-12-31.
    let input = [
        item(Some("2026-12-31"), false, 90),
        item(Some("2026-12-28"), false, 80),
        item(Some("2026-12-27"), false, 70),
        item(Some("2026-12-22"), false, 61),
        item(Some("2026-12-22"), false, 60),
        item(Some("2026-12-21"), false, 51),
        item(Some("2026-12-21"), false, 50),
        item(Some("2026-12-20"), false, 41),
        item(Some("2026-12-20"), false, 40),
        item(Some("2026-12-15"), false, 30),
        // Excluded from all four active buckets:
        item(Some("2027-01-01"), false, 100),
        item(None, false, 101),
        item(Some("2026-12-19"), true, 102),
        item(Some("2026-12-21"), true, 103),
    ];
    let grouped = group_due_windows(mon_windows, input);
    assert_eq!(
        grouped,
        DueWindowGroups {
            overdue: vec![
                item(Some("2026-12-15"), false, 30),
                item(Some("2026-12-20"), false, 40),
                item(Some("2026-12-20"), false, 41),
            ],
            today: vec![
                item(Some("2026-12-21"), false, 50),
                item(Some("2026-12-21"), false, 51),
            ],
            this_week: vec![
                item(Some("2026-12-22"), false, 60),
                item(Some("2026-12-22"), false, 61),
                item(Some("2026-12-27"), false, 70),
            ],
            this_month: vec![
                item(Some("2026-12-28"), false, 80),
                item(Some("2026-12-31"), false, 90),
            ],
        }
    );

    // Sunday start (7) on Monday 2026-12-21: week is 2026-12-20..=2026-12-26.
    // Sunday 2026-12-20 is < today so overdue; Sunday 2026-12-27 starts next week -> ThisMonth.
    let sun_windows = DateWindows::parse("2026-12-21", 7).unwrap();
    let sun_grouped = group_due_windows(
        sun_windows,
        [
            item(Some("2026-12-20"), false, 1),
            item(Some("2026-12-21"), false, 2),
            item(Some("2026-12-26"), false, 3),
            item(Some("2026-12-27"), false, 4),
        ],
    );
    assert_eq!(
        sun_grouped,
        DueWindowGroups {
            overdue: vec![item(Some("2026-12-20"), false, 1)],
            today: vec![item(Some("2026-12-21"), false, 2)],
            this_week: vec![item(Some("2026-12-26"), false, 3)],
            this_month: vec![item(Some("2026-12-27"), false, 4)],
        }
    );

    // Wednesday start (3) on Monday 2026-12-21: week is 2026-12-16..=2026-12-22.
    let wed_windows = DateWindows::parse("2026-12-21", 3).unwrap();
    let wed_grouped = group_due_windows(
        wed_windows,
        [
            item(Some("2026-12-22"), false, 1),
            item(Some("2026-12-23"), false, 2),
        ],
    );
    assert_eq!(
        wed_grouped,
        DueWindowGroups {
            overdue: Vec::new(),
            today: Vec::new(),
            this_week: vec![item(Some("2026-12-22"), false, 1)],
            this_month: vec![item(Some("2026-12-23"), false, 2)],
        }
    );

    // Year-end crossing: on 2026-12-30 (Wed, week_start = 1), week spans to 2027-01-03.
    let year_end_windows = DateWindows::parse("2026-12-30", 1).unwrap();
    let year_end_grouped = group_due_windows(
        year_end_windows,
        [
            item(Some("2026-12-29"), false, 1),
            item(Some("2026-12-30"), false, 2),
            item(Some("2026-12-31"), false, 3),
            item(Some("2027-01-03"), false, 4),
            item(Some("2027-01-04"), false, 5),
        ],
    );
    assert_eq!(
        year_end_grouped,
        DueWindowGroups {
            overdue: vec![item(Some("2026-12-29"), false, 1)],
            today: vec![item(Some("2026-12-30"), false, 2)],
            this_week: vec![
                item(Some("2026-12-31"), false, 3),
                item(Some("2027-01-03"), false, 4),
            ],
            this_month: Vec::new(),
        }
    );

    // Leap-year February boundary (2024-02-01, week_start = 1) vs non-leap (2027-02-01).
    let leap_feb = DateWindows::parse("2024-02-01", 1).unwrap();
    let leap_grouped = group_due_windows(
        leap_feb,
        [
            item(Some("2024-02-29"), false, 1),
            item(Some("2024-03-01"), false, 2),
        ],
    );
    assert_eq!(
        leap_grouped.this_month,
        vec![item(Some("2024-02-29"), false, 1)]
    );

    let non_leap_feb = DateWindows::parse("2027-02-01", 1).unwrap();
    let non_leap_grouped = group_due_windows(
        non_leap_feb,
        [
            item(Some("2027-02-28"), false, 1),
            item(Some("2027-03-01"), false, 2),
        ],
    );
    assert_eq!(
        non_leap_grouped.this_month,
        vec![item(Some("2027-02-28"), false, 1)]
    );
}

async fn grant_team(pool: &PgPool, person: Uuid, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, 'my_work.team', $2)",
    )
    .bind(person)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_team(
    pool: &PgPool,
    team_id: Uuid,
    manager_id: Uuid,
    name: &str,
    archived: bool,
    members: &[Uuid],
) {
    sqlx::query(
        "INSERT INTO team (id, created_by, name, manager_id, archived)
         VALUES ($1, $2, $3, $2, $4)",
    )
    .bind(team_id)
    .bind(manager_id)
    .bind(name)
    .bind(archived)
    .execute(pool)
    .await
    .unwrap();

    for member in members {
        sqlx::query(
            "INSERT INTO team_member (id, created_by, team_id, person_id)
             VALUES (gen_random_uuid(), $1, $2, $3)
             ON CONFLICT (team_id, person_id) DO NOTHING",
        )
        .bind(manager_id)
        .bind(team_id)
        .bind(member)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_candidates_filters_managed_staff_excludes_peers_self_tombstones_and_bounds(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant_team(&pool, ALICE, "team").await;
    grant_team(&pool, BOB, "team").await;
    grant_team(&pool, OUTSIDER, "all").await;

    let staff2 = Uuid::from_u128(0x14);
    let other_mgr = Uuid::from_u128(0x15);
    let inactive_staff = Uuid::from_u128(0x16);
    let erased_staff = Uuid::from_u128(0x17);
    let invited_staff = Uuid::from_u128(0x18);
    let archived_only_staff = Uuid::from_u128(0x19);

    for (id, name, email, status, erased) in [
        (
            staff2,
            "StaffTwo",
            "staff2@example.invalid",
            "active",
            false,
        ),
        (
            other_mgr,
            "OtherMgr",
            "othermgr@example.invalid",
            "active",
            false,
        ),
        (
            inactive_staff,
            "Inactive",
            "inactive@example.invalid",
            "inactive",
            false,
        ),
        (
            erased_staff,
            "Erased",
            "erased@example.invalid",
            "inactive",
            true,
        ),
        (
            invited_staff,
            "Invited",
            "invited@example.invalid",
            "invited",
            false,
        ),
        (
            archived_only_staff,
            "ArchivedOnly",
            "archived@example.invalid",
            "active",
            false,
        ),
    ] {
        sqlx::query(
            "INSERT INTO person (id, company_id, created_by, name, email, status, anonymized_at)
             VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $7 THEN now() ELSE NULL END)",
        )
        .bind(id)
        .bind(COMPANY_A)
        .bind(ALICE)
        .bind(name)
        .bind(email)
        .bind(status)
        .bind(erased)
        .execute(&pool)
        .await
        .unwrap();
    }

    let team_managed = Uuid::from_u128(0xb1);
    let team_peer = Uuid::from_u128(0xb2);
    let team_archived = Uuid::from_u128(0xb3);

    seed_team(
        &pool,
        team_managed,
        ALICE,
        "Managed",
        false,
        &[
            ALICE,
            BOB,
            staff2,
            inactive_staff,
            erased_staff,
            invited_staff,
        ],
    )
    .await;
    // Alice is a member (peer) in team_peer, managed by other_mgr.
    seed_team(
        &pool,
        team_peer,
        other_mgr,
        "PeerTeam",
        false,
        &[ALICE, OUTSIDER],
    )
    .await;
    seed_team(
        &pool,
        team_archived,
        ALICE,
        "OldTeam",
        true,
        &[archived_only_staff],
    )
    .await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Empty projection returns empty items, no cursor, and company DateWindows.
    let expected_today: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    let expected_windows = DateWindows::parse(&expected_today, 1).unwrap();
    let empty = team_candidates(&app_alice, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(
        empty,
        TeamCandidatePage {
            items: Vec::new(),
            next_after: None,
            windows: expected_windows,
        }
    );

    let t_bob_early = task_id(10);
    let t_staff2_same_high = task_id(30);
    let t_bob_same_low = task_id(20);
    let t_staff2_undated = task_id(40);
    let t_self = task_id(1);
    let t_peer = task_id(2);
    let t_other_mgr = task_id(3);
    let t_inactive = task_id(4);
    let t_erased = task_id(5);
    let t_invited = task_id(6);
    let t_archived = task_id(7);
    let t_tombstone = task_id(8);

    insert_active(&pool, COMPANY_A, t_bob_early, 2, BOB, Some("2027-01-01")).await;
    insert_active(
        &pool,
        COMPANY_A,
        t_staff2_same_high,
        5,
        staff2,
        Some("2027-01-10"),
    )
    .await;
    insert_active(&pool, COMPANY_A, t_bob_same_low, 3, BOB, Some("2027-01-10")).await;
    insert_active(&pool, COMPANY_A, t_staff2_undated, 7, staff2, None).await;
    insert_active(&pool, COMPANY_A, t_self, 9, ALICE, Some("2026-12-01")).await;
    insert_active(&pool, COMPANY_A, t_peer, 9, OUTSIDER, Some("2026-12-02")).await;
    insert_active(
        &pool,
        COMPANY_A,
        t_other_mgr,
        9,
        other_mgr,
        Some("2026-12-03"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_inactive,
        9,
        inactive_staff,
        Some("2026-12-04"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_erased,
        9,
        erased_staff,
        Some("2026-12-05"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_invited,
        9,
        invited_staff,
        Some("2026-12-06"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_archived,
        9,
        archived_only_staff,
        Some("2026-12-07"),
    )
    .await;
    insert_tombstone(&pool, COMPANY_A, BOB, t_tombstone, 11).await;

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    let expected = vec![
        TeamCandidate {
            task_id: t_bob_early,
            revision: 2,
        },
        TeamCandidate {
            task_id: t_bob_same_low,
            revision: 3,
        },
        TeamCandidate {
            task_id: t_staff2_same_high,
            revision: 5,
        },
        TeamCandidate {
            task_id: t_staff2_undated,
            revision: 7,
        },
    ];

    let all_managed = team_candidates(&app_alice, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(all_managed.items, expected);
    assert_eq!(all_managed.next_after, None);

    // Peers (including OUTSIDER with my_work.team = 'all') get no shared-team or all-scope bypass.
    let bob_view = team_candidates(&app_bob, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(bob_view.items, Vec::new());
    let outsider_view = team_candidates(&app_outsider, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(outsider_view.items, Vec::new());

    // Even when Alice has my_work.team = 'all' and superadmin, she still sees only managed staff.
    sqlx::query(
        "UPDATE person_grant SET scope = 'all' WHERE person_id = $1 AND capability = 'my_work.team'",
    )
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    let owner_role = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'OwnerTeamTest', true)",
    )
    .bind(owner_role)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES (gen_random_uuid(), $1, $1, $2)",
    )
    .bind(ALICE)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    let superadmin_managed = team_candidates(&app_alice, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(superadmin_managed.items, expected);

    // Bounded scan of 100 projection rows skips the 6 earlier non-managed rows (leaving 94),
    // and paging past them hits full DEFAULT_CANDIDATE_LIMIT (100) and MAX_CANDIDATE_LIMIT (200)
    // boundaries even with 200+ distinct managed staff.
    for i in 100..405_u128 {
        let extra_staff = Uuid::from_u128(0x1000 + i);
        sqlx::query(
            "INSERT INTO person (id, company_id, created_by, name, email, status)
             VALUES ($1, $2, $3, $4, $5, 'active')",
        )
        .bind(extra_staff)
        .bind(COMPANY_A)
        .bind(ALICE)
        .bind(format!("Staff {i}"))
        .bind(format!("staff{i}@example.invalid"))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO team_member (id, created_by, team_id, person_id)
             VALUES (gen_random_uuid(), $1, $2, $3)",
        )
        .bind(ALICE)
        .bind(team_managed)
        .bind(extra_staff)
        .execute(&pool)
        .await
        .unwrap();
        insert_active(
            &pool,
            COMPANY_A,
            task_id(i),
            1,
            extra_staff,
            Some("2028-01-01"),
        )
        .await;
    }
    let mixed_default_page = team_candidates(&app_alice, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(mixed_default_page.items.len(), DEFAULT_CANDIDATE_LIMIT - 6);
    assert!(mixed_default_page.next_after.is_some());

    let full_default_page = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: mixed_default_page.next_after,
            limit: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(full_default_page.items.len(), DEFAULT_CANDIDATE_LIMIT);
    assert!(full_default_page.next_after.is_some());

    let full_max_page = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: mixed_default_page.next_after,
            limit: Some(MAX_CANDIDATE_LIMIT),
        },
    )
    .await
    .unwrap();
    assert_eq!(full_max_page.items.len(), MAX_CANDIDATE_LIMIT);
    assert!(full_max_page.next_after.is_some());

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
async fn team_candidates_progresses_opaque_cursor_across_hidden_pages_without_oracle(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    grant_team(&pool, ALICE, "team").await;

    let other_mgr = Uuid::from_u128(0x15);
    let inactive_staff = Uuid::from_u128(0x16);
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status) VALUES
         ($1, $2, $3, 'OtherMgr', 'othermgr2@example.invalid', 'active'),
         ($4, $2, $3, 'Inactive', 'inactive2@example.invalid', 'inactive')",
    )
    .bind(other_mgr)
    .bind(COMPANY_A)
    .bind(ALICE)
    .bind(inactive_staff)
    .execute(&pool)
    .await
    .unwrap();

    seed_team(
        &pool,
        Uuid::from_u128(0xb1),
        ALICE,
        "Managed",
        false,
        &[ALICE, BOB, inactive_staff],
    )
    .await;
    seed_team(
        &pool,
        Uuid::from_u128(0xb2),
        other_mgr,
        "PeerTeam",
        false,
        &[ALICE, OUTSIDER],
    )
    .await;

    // Interleave completely hidden pages (peers / inactive) before and between managed rows.
    let t_hidden_1 = task_id(1);
    let t_hidden_2 = task_id(2);
    let t_bob_1 = task_id(3);
    let t_hidden_3 = task_id(4);
    let t_hidden_4 = task_id(5);
    let t_hidden_5 = task_id(6);
    let t_self = task_id(7);
    let t_bob_2 = task_id(8);
    let t_foreign = task_id(9);
    let t_tombstone = task_id(10);
    let t_missing = task_id(999);

    insert_active(
        &pool,
        COMPANY_A,
        t_hidden_1,
        1,
        OUTSIDER,
        Some("2027-02-01"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_hidden_2,
        1,
        inactive_staff,
        Some("2027-02-02"),
    )
    .await;
    insert_active(&pool, COMPANY_A, t_bob_1, 2, BOB, Some("2027-02-03")).await;
    insert_active(
        &pool,
        COMPANY_A,
        t_hidden_3,
        1,
        OUTSIDER,
        Some("2027-02-04"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_hidden_4,
        1,
        other_mgr,
        Some("2027-02-05"),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_A,
        t_hidden_5,
        1,
        inactive_staff,
        Some("2027-02-06"),
    )
    .await;
    insert_active(&pool, COMPANY_A, t_self, 1, ALICE, Some("2027-02-07")).await;
    insert_active(&pool, COMPANY_A, t_bob_2, 3, BOB, None).await;
    insert_active(&pool, COMPANY_B, t_foreign, 8, FOREIGN, Some("2027-02-02")).await;
    insert_tombstone(&pool, COMPANY_A, BOB, t_tombstone, 4).await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);

    // Page 1 inspects [t_hidden_1, t_hidden_2]: returns empty items with an opaque next_after cursor.
    let page1 = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page1.items, Vec::new());
    let cursor1 = page1.next_after.expect("hidden page 1 must keep cursor");

    // Opaque Debug formatting never leaks hidden task IDs or due dates.
    let page1_debug = format!("{page1:?}");
    assert!(!page1_debug.contains(&t_hidden_1.to_string()));
    assert!(!page1_debug.contains(&t_hidden_2.to_string()));
    assert!(!page1_debug.contains("2027-02-01"));
    assert!(!page1_debug.contains("2027-02-02"));

    // Page 2 inspects [t_bob_1, t_hidden_3]: returns [t_bob_1] and cursor anchored on hidden row.
    let page2 = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2.items,
        vec![TeamCandidate {
            task_id: t_bob_1,
            revision: 2,
        }]
    );
    let cursor2 = page2.next_after.expect("page 2 must keep cursor");
    let cursor2_debug = format!("{cursor2:?}");
    assert!(!cursor2_debug.contains(&t_hidden_3.to_string()));
    assert!(!cursor2_debug.contains("2027-02-04"));

    // Page 3 inspects [t_hidden_4, t_hidden_5]: another completely hidden intermediate page.
    let page3 = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page3.items, Vec::new());
    let cursor3 = page3.next_after.expect("hidden page 3 must keep cursor");
    let cursor3_debug = format!("{cursor3:?}");
    assert!(!cursor3_debug.contains(&t_hidden_5.to_string()));
    assert!(!cursor3_debug.contains("2027-02-06"));

    // Page 4 skips t_self and sees t_bob_2 (undated), ending with next_after = None.
    let page4 = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: Some(cursor3),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page4.items,
        vec![TeamCandidate {
            task_id: t_bob_2,
            revision: 3,
        }]
    );
    assert_eq!(page4.next_after, None);

    // Removing the cursor anchor row between pages and reopening a tombstone keep working cleanly.
    sqlx::query(
        "UPDATE my_work_task_projection
         SET revision = 5, assignee_id = $3, due_on = '2027-02-08'::date, removed_at = NULL, updated_at = now()
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(t_tombstone)
    .bind(BOB)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE my_work_task_projection
         SET revision = 2, assignee_id = NULL, due_on = NULL, removed_at = now(), updated_at = now()
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(t_hidden_5)
    .execute(&pool)
    .await
    .unwrap();

    let after_reopen = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: Some(cursor3),
            limit: Some(10),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        after_reopen.items,
        vec![
            TeamCandidate {
                task_id: t_tombstone,
                revision: 5,
            },
            TeamCandidate {
                task_id: t_bob_2,
                revision: 3,
            },
        ]
    );

    // No hidden ID oracle: probes naming missing, foreign, peer, self, or removed tasks
    // at the same keyset position all return identical results.
    let due_probe = Some(LocalDate::parse("2027-02-02").unwrap());
    let expected_after_probe = vec![
        TeamCandidate {
            task_id: t_bob_1,
            revision: 2,
        },
        TeamCandidate {
            task_id: t_tombstone,
            revision: 5,
        },
        TeamCandidate {
            task_id: t_bob_2,
            revision: 3,
        },
    ];
    for probe in [t_missing, t_foreign, t_hidden_1, t_self, t_hidden_5] {
        let res = team_candidates(
            &app_alice,
            TeamCandidateQuery {
                after: Some(TeamCandidateCursor {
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

    for probe in [t_missing, t_foreign, t_hidden_1, t_self, t_hidden_5] {
        let res = team_candidates(
            &app_alice,
            TeamCandidateQuery {
                after: Some(TeamCandidateCursor {
                    due_on: None,
                    task_id: probe,
                }),
                limit: Some(10),
            },
        )
        .await
        .unwrap();
        let expected_undated = if t_bob_2 > probe {
            vec![TeamCandidate {
                task_id: t_bob_2,
                revision: 3,
            }]
        } else {
            Vec::new()
        };
        assert_eq!(res.items, expected_undated);
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_candidates_enforces_revoked_management_scope_refusals_and_validation_under_app_grants(
    pool: PgPool,
) {
    fixture(&pool).await;

    let other_mgr = Uuid::from_u128(0x15);
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $3, 'OtherMgr', 'othermgr3@example.invalid', 'active')",
    )
    .bind(other_mgr)
    .bind(COMPANY_A)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();

    let team_id = Uuid::from_u128(0xb1);
    seed_team(&pool, team_id, ALICE, "Managed", false, &[ALICE, BOB]).await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Having only my_work.view + my_work.duties (no my_work.team) is refused even on empty projection.
    grant_view(&pool, OUTSIDER, "all").await;
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, 'my_work.duties', 'all')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        team_candidates(&app_outsider, TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Own scope on my_work.team is refused even on empty projection and with rows present.
    grant_team(&pool, OUTSIDER, "own").await;
    assert_eq!(
        team_candidates(&app_outsider, TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    let t1 = task_id(1);
    let t2 = task_id(2);
    insert_active(&pool, COMPANY_A, t1, 1, BOB, Some("2027-03-01")).await;
    insert_active(&pool, COMPANY_A, t2, 1, BOB, Some("2027-03-02")).await;
    assert_eq!(
        team_candidates(&app_outsider, TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Role grant enables page 1, then role_deny on my_work.team or my_work.view revokes page 2.
    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Manager', false)",
    )
    .bind(role_id)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id, created_by, role_id, capability, scope)
         VALUES ($1, $2, $3, 'my_work.team', 'team')",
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

    let page1 = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.items,
        vec![TeamCandidate {
            task_id: t1,
            revision: 1,
        }]
    );
    assert!(page1.next_after.is_some());

    for denied_cap in ["my_work.team", "my_work.view"] {
        sqlx::query(
            "INSERT INTO role_deny (id, created_by, role_id, capability, source)
             VALUES ($1, $2, $3, $4, 'owner_switch')",
        )
        .bind(Uuid::now_v7())
        .bind(ALICE)
        .bind(role_id)
        .bind(denied_cap)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            team_candidates(
                &app_alice,
                TeamCandidateQuery {
                    after: page1.next_after,
                    limit: Some(1),
                },
            )
            .await,
            Err(ActionError::Denied)
        );
        sqlx::query("DELETE FROM role_deny WHERE role_id = $1")
            .bind(role_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Revoking management between pages (manager change, membership removal, team archival,
    // or staff deactivation) excludes Bob's page 2 tasks immediately while still advancing cursor.
    sqlx::query("UPDATE team SET manager_id = $2 WHERE id = $1")
        .bind(team_id)
        .bind(other_mgr)
        .execute(&pool)
        .await
        .unwrap();
    let after_mgr_change = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: page1.next_after,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_mgr_change.items, Vec::new());

    sqlx::query("UPDATE team SET manager_id = $2 WHERE id = $1")
        .bind(team_id)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM team_member WHERE team_id = $1 AND person_id = $2")
        .bind(team_id)
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let after_member_removed = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: page1.next_after,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_member_removed.items, Vec::new());

    sqlx::query(
        "INSERT INTO team_member (id, created_by, team_id, person_id) VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(team_id)
    .bind(BOB)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE team SET archived = true WHERE id = $1")
        .bind(team_id)
        .execute(&pool)
        .await
        .unwrap();
    let after_archived = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: page1.next_after,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_archived.items, Vec::new());

    sqlx::query("UPDATE team SET archived = false WHERE id = $1")
        .bind(team_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let after_bob_inactive = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: page1.next_after,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_bob_inactive.items, Vec::new());

    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let restored_page2 = team_candidates(
        &app_alice,
        TeamCandidateQuery {
            after: page1.next_after,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        restored_page2.items,
        vec![TeamCandidate {
            task_id: t2,
            revision: 1,
        }]
    );

    // Removing the role assignment itself revokes immediately.
    sqlx::query("DELETE FROM person_role WHERE person_id = $1 AND role_id = $2")
        .bind(ALICE)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_candidates(&app_alice, TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Re-grant via person_grant and verify unknown, expired, inactive, anonymized callers,
    // plus disabled plugin and invalid query bounds.
    grant_team(&pool, ALICE, "team").await;

    static UNKNOWN_HASH: [u8; 32] = [0xe1; 32];
    assert_eq!(
        team_candidates(&ctx(&app, &UNKNOWN_HASH), TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    static EXPIRED_HASH: [u8; 32] = [0xe2; 32];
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
        team_candidates(&ctx(&app, &EXPIRED_HASH), TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_candidates(&app_alice, TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_candidates(&app_alice, TeamCandidateQuery::default()).await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE person SET status = 'active', anonymized_at = NULL WHERE id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_candidates(&app_alice, TeamCandidateQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        team_candidates(
            &app_alice,
            TeamCandidateQuery {
                after: page1.next_after,
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::PluginDisabled)
    );

    assert_eq!(
        team_candidates(
            &app_alice,
            TeamCandidateQuery {
                after: None,
                limit: Some(0),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        team_candidates(
            &app_alice,
            TeamCandidateQuery {
                after: None,
                limit: Some(MAX_CANDIDATE_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        team_candidates(
            &app_alice,
            TeamCandidateQuery {
                after: Some(TeamCandidateCursor {
                    due_on: None,
                    task_id: Uuid::nil(),
                }),
                limit: Some(10),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    use serde::Deserialize;
    use serde::de::value::MapDeserializer;
    for rejected_field in [
        "extra",
        "today",
        "timezone",
        "week_start",
        "company_id",
        "manager_id",
        "staff_ids",
    ] {
        let unknown = MapDeserializer::<_, serde::de::value::Error>::new(
            [(rejected_field, "override")].into_iter(),
        );
        let err = TeamCandidateQuery::deserialize(unknown).unwrap_err();
        assert!(
            err.to_string()
                .contains(&format!("unknown field `{rejected_field}`")),
            "{rejected_field}: {err}"
        );
    }
    let bad_date = MapDeserializer::<_, serde::de::value::Error>::new(
        [
            ("due_on", "2027-02-30"),
            ("task_id", "00000000-0000-0000-0000-000000000001"),
        ]
        .into_iter(),
    );
    assert!(TeamCandidateCursor::deserialize(bad_date).is_err());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_candidates_isolates_foreign_companies_and_sorts_overdue_first_under_app_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;

    let foreign_staff = Uuid::from_u128(0x22);
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $3, 'ForeignStaff', 'fstaff@example.invalid', 'active')",
    )
    .bind(foreign_staff)
    .bind(COMPANY_B)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();

    seed_team(
        &pool,
        Uuid::from_u128(0xb1),
        ALICE,
        "TeamA",
        false,
        &[ALICE, BOB],
    )
    .await;
    seed_team(
        &pool,
        Uuid::from_u128(0xb2),
        FOREIGN,
        "TeamB",
        false,
        &[FOREIGN, foreign_staff],
    )
    .await;

    sqlx::query("UPDATE company SET timezone = 'Atlantic/Azores', week_start = 7 WHERE id = $1")
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE company SET timezone = 'Asia/Nicosia', week_start = 3 WHERE id = $1")
        .bind(COMPANY_B)
        .execute(&pool)
        .await
        .unwrap();

    grant_team(&pool, ALICE, "team").await;
    grant_team(&pool, FOREIGN, "all").await;

    let app_kiritimati = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(&mut *conn).await?;
                sqlx::query("SET TIME ZONE 'Pacific/Kiritimati'")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let app = as_app(&pool).await;
    let app_alice = ctx(&app_kiritimati, &ALICE_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    let a_yesterday_str: String = sqlx::query_scalar(
        "SELECT to_char(((now() AT TIME ZONE 'Atlantic/Azores')::date - 1), 'YYYY-MM-DD')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let a_today_str: String = sqlx::query_scalar(
        "SELECT to_char((now() AT TIME ZONE 'Atlantic/Azores')::date, 'YYYY-MM-DD')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let a_tomorrow_str: String = sqlx::query_scalar(
        "SELECT to_char(((now() AT TIME ZONE 'Atlantic/Azores')::date + 1), 'YYYY-MM-DD')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let b_today_str: String = sqlx::query_scalar(
        "SELECT to_char((now() AT TIME ZONE 'Asia/Nicosia')::date, 'YYYY-MM-DD')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let t_a_undated = task_id(601);
    let t_a_tomorrow = task_id(602);
    let t_a_today = task_id(603);
    let t_a_overdue = task_id(604);
    let t_corrupt_cross_company = task_id(605);
    let t_b_today = task_id(606);

    insert_active(&pool, COMPANY_A, t_a_undated, 1, BOB, None).await;
    insert_active(
        &pool,
        COMPANY_A,
        t_a_tomorrow,
        1,
        BOB,
        Some(&a_tomorrow_str),
    )
    .await;
    insert_active(&pool, COMPANY_A, t_a_today, 1, BOB, Some(&a_today_str)).await;
    insert_active(
        &pool,
        COMPANY_A,
        t_a_overdue,
        1,
        BOB,
        Some(&a_yesterday_str),
    )
    .await;
    // Even if a corrupt projection row in Company A points to a Company B assignee, it is excluded.
    insert_active(
        &pool,
        COMPANY_A,
        t_corrupt_cross_company,
        1,
        foreign_staff,
        Some(&a_yesterday_str),
    )
    .await;
    insert_active(
        &pool,
        COMPANY_B,
        t_b_today,
        2,
        foreign_staff,
        Some(&b_today_str),
    )
    .await;

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    let page_a = team_candidates(&app_alice, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(page_a.windows, DateWindows::parse(&a_today_str, 7).unwrap());
    assert_eq!(
        page_a.items,
        vec![
            TeamCandidate {
                task_id: t_a_overdue,
                revision: 1,
            },
            TeamCandidate {
                task_id: t_a_today,
                revision: 1,
            },
            TeamCandidate {
                task_id: t_a_tomorrow,
                revision: 1,
            },
            TeamCandidate {
                task_id: t_a_undated,
                revision: 1,
            },
        ]
    );

    let page_b = team_candidates(&app_foreign, TeamCandidateQuery::default())
        .await
        .unwrap();
    assert_eq!(page_b.windows, DateWindows::parse(&b_today_str, 3).unwrap());
    assert_eq!(
        page_b.items,
        vec![TeamCandidate {
            task_id: t_b_today,
            revision: 2,
        }]
    );

    // Grouping via page_a.group_due_windows puts the one-day-overdue item in Overdue ahead of Today.
    let a_yesterday = LocalDate::parse(&a_yesterday_str).unwrap();
    let a_today = LocalDate::parse(&a_today_str).unwrap();
    let a_tomorrow = LocalDate::parse(&a_tomorrow_str).unwrap();
    let grouped_a = page_a.group_due_windows([
        DueKey {
            due_on: Some(a_tomorrow),
            completed: false,
            tie: t_a_tomorrow,
        },
        DueKey {
            due_on: Some(a_today),
            completed: false,
            tie: t_a_today,
        },
        DueKey {
            due_on: Some(a_yesterday),
            completed: false,
            tie: t_a_overdue,
        },
        DueKey {
            due_on: None,
            completed: false,
            tie: t_a_undated,
        },
    ]);
    assert_eq!(
        grouped_a.overdue,
        vec![DueKey {
            due_on: Some(a_yesterday),
            completed: false,
            tie: t_a_overdue,
        }]
    );
    assert_eq!(
        grouped_a.today,
        vec![DueKey {
            due_on: Some(a_today),
            completed: false,
            tie: t_a_today,
        }]
    );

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
