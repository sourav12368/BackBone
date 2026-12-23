#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::actions::activity::{
        ActivityAction, ActivityEntry, ActivityPage, ActivityQuery, ActorRef, DEFAULT_LIMIT,
        MAX_LIMIT, list,
    };

    async fn make_owner(pool: &PgPool) -> Uuid {
        let owner_role = add_owner_role(pool).await;
        sqlx::query(
            "INSERT INTO person_role (id,created_by,person_id,role_id)
             VALUES (gen_random_uuid(),$1,$1,$2)",
        )
        .bind(ACTOR)
        .bind(owner_role)
        .execute(pool)
        .await
        .unwrap();
        owner_role
    }

    async fn setup_second_company(
        pool: &PgPool,
        owner_role: Uuid,
        token: [u8; 32],
    ) -> (Uuid, Uuid) {
        sqlx::raw_sql("DROP INDEX IF EXISTS company_single_install")
            .execute(pool)
            .await
            .unwrap();
        let company = Uuid::now_v7();
        let owner = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ($1,$2,'Other Co','UTC','GBP',1,'GB')",
        )
        .bind(company)
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ($1,$2,$1,'Other Owner','other-owner@example.invalid','active')",
        )
        .bind(owner)
        .bind(company)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person_role (id,created_by,person_id,role_id)
             VALUES (gen_random_uuid(),$1,$1,$2)",
        )
        .bind(owner)
        .bind(owner_role)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
        )
        .bind(owner)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();
        (company, owner)
    }

    #[test]
    fn allow_list_classifies_all_core_actions_and_collapses_unknown_without_raw_text() {
        let known = [
            ("core.install", ActivityAction::CompanyInstalled),
            ("core.sign_in", ActivityAction::SessionStarted),
            ("core.sign_out", ActivityAction::SessionEnded),
            ("core.reset_request", ActivityAction::ResetRequested),
            ("core.reset_claim", ActivityAction::ResetClaimed),
            ("core.reset_delivery", ActivityAction::ResetDelivered),
            ("core.reset_cleanup", ActivityAction::ResetCleaned),
            ("core.password_reset", ActivityAction::PasswordChanged),
            ("core.person_export", ActivityAction::PersonExportedSelf),
            (
                "core.person_export_admin",
                ActivityAction::PersonExportedAdmin,
            ),
            ("core.consent_record", ActivityAction::ConsentRecorded),
            ("core.consent_withdraw", ActivityAction::ConsentWithdrawn),
            ("core.regional_save", ActivityAction::RegionalSaved),
            ("core.person_invite", ActivityAction::PersonInvited),
            ("core.invitation_resend", ActivityAction::InvitationResent),
            (
                "core.invitation_start",
                ActivityAction::InvitationSetupStarted,
            ),
            ("core.invitation_accept", ActivityAction::InvitationAccepted),
            ("core.invitation_cleanup", ActivityAction::InvitationCleaned),
            ("core.person_deactivate", ActivityAction::PersonDeactivated),
            ("core.person_erase", ActivityAction::PersonErased),
            ("core.person_hold_set", ActivityAction::PersonHoldChanged),
            ("core.retention_save", ActivityAction::RetentionSaved),
            (
                "core.processing_activity_save",
                ActivityAction::ProcessingActivitySaved,
            ),
            (
                "core.processing_activity_export",
                ActivityAction::ProcessingRegisterExported,
            ),
            ("core.breach_record", ActivityAction::BreachRecorded),
            ("core.breach_revise", ActivityAction::BreachRevised),
            ("core.breach_export", ActivityAction::BreachRegisterExported),
            ("core.dpia_record", ActivityAction::DpiaRecorded),
            ("core.dpia_revise", ActivityAction::DpiaRevised),
            ("core.dpia_export", ActivityAction::DpiaRegisterExported),
            ("core.role_save", ActivityAction::RoleSaved),
            ("core.role_assign", ActivityAction::RoleAssigned),
            ("core.group_save", ActivityAction::GroupSaved),
            ("core.group_member_set", ActivityAction::GroupMemberChanged),
            ("core.view_as", ActivityAction::ViewedAs),
            ("core.plugin_toggle", ActivityAction::PluginToggled),
            ("core.plugin_role_set", ActivityAction::PluginRoleChanged),
            ("core.brand_update", ActivityAction::BrandUpdated),
        ];
        for (raw, expected) in known {
            assert_eq!(ActivityAction::from_action_name(raw), expected, "{raw}");
        }

        let raw_unknown = "custom.action: Alice Smith <alice@example.invalid>";
        let action = ActivityAction::from_action_name(raw_unknown);
        assert_eq!(action, ActivityAction::Unknown);
        let entry = ActivityEntry {
            id: Uuid::now_v7(),
            actor: ActorRef::System,
            action,
            subject: Uuid::now_v7(),
            occurred_at: "2026-12-20T00:00:00.000000Z".to_owned(),
        };
        let serialized = serde_json::to_string(&entry).unwrap();
        let debugged = format!("{entry:?}");
        assert!(serialized.contains("\"unknown\""));
        assert!(!serialized.contains("Alice"));
        assert!(!serialized.contains("alice@example.invalid"));
        assert!(!serialized.contains("custom.action"));
        assert!(!debugged.contains("Alice"));
        assert!(!debugged.contains("custom.action"));
    }

    #[test]
    fn query_validation_rejects_nil_cursor_and_out_of_range_limits() {
        assert_eq!(ActivityQuery::default().validate(), Ok(()));
        assert_eq!(
            ActivityQuery {
                before: Some(Uuid::now_v7()),
                limit: Some(1),
            }
            .validate(),
            Ok(())
        );
        assert_eq!(
            ActivityQuery {
                before: None,
                limit: Some(MAX_LIMIT),
            }
            .validate(),
            Ok(())
        );
        assert_eq!(
            ActivityQuery {
                before: Some(Uuid::nil()),
                limit: None,
            }
            .validate(),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            ActivityQuery {
                before: None,
                limit: Some(0),
            }
            .validate(),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            ActivityQuery {
                before: None,
                limit: Some(MAX_LIMIT + 1),
            }
            .validate(),
            Err(ActionError::Invalid)
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn activity_read_refuses_narrow_permissions_and_bad_sessions_without_auditing(
        pool: PgPool,
    ) {
        fixture(&pool).await;
        // Give TARGET all three admin.* capabilities and even a forged person_grant for superadmin.
        sqlx::raw_sql(
            "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
             SELECT gen_random_uuid(),created_by,id,c,'all'
             FROM role, unnest(ARRAY['admin.people','admin.roles','admin.settings']) c;
             INSERT INTO person_role (id,created_by,person_id,role_id)
             SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000002',id FROM role;
             INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                     '00000000-0000-0000-0000-000000000002','superadmin','all');",
        )
        .execute(&pool)
        .await
        .unwrap();

        let narrow_admin = Ctx {
            pool: &pool,
            session_hash: &[2; 32],
        };
        assert_eq!(
            list(&narrow_admin, ActivityQuery::default()).await,
            Err(ActionError::Denied)
        );

        let unknown_session = Ctx {
            pool: &pool,
            session_hash: &[99; 32],
        };
        assert_eq!(
            list(&unknown_session, ActivityQuery::default()).await,
            Err(ActionError::Denied)
        );

        // Even an owner whose session expired or whose person is inactive/erased is denied.
        make_owner(&pool).await;
        let expired_hash = [88u8; 32];
        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()-interval '1 minute')",
        )
        .bind(ACTOR)
        .bind(&expired_hash[..])
        .execute(&pool)
        .await
        .unwrap();
        let expired_owner = Ctx {
            pool: &pool,
            session_hash: &expired_hash,
        };
        assert_eq!(
            list(&expired_owner, ActivityQuery::default()).await,
            Err(ActionError::Denied)
        );

        let owner_ctx = Ctx {
            pool: &pool,
            session_hash: &[1; 32],
        };
        assert!(list(&owner_ctx, ActivityQuery::default()).await.is_ok());

        sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
            .bind(ACTOR)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            list(&owner_ctx, ActivityQuery::default()).await,
            Err(ActionError::Denied)
        );

        sqlx::query("UPDATE person SET anonymized_at=now() WHERE id=$1")
            .bind(ACTOR)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            list(&owner_ctx, ActivityQuery::default()).await,
            Err(ActionError::Denied)
        );

        // Reading activity (denied or allowed) must never write events or audit entries.
        assert_eq!(counts(&pool).await.2, 0);
        assert_eq!(counts(&pool).await.3, 0);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn activity_read_works_under_deployed_app_role_for_m2_and_system_actions(pool: PgPool) {
        fixture(&pool).await;
        make_owner(&pool).await;
        grant(&pool).await;
        grant_roles(&pool).await;
        seal_seed(&pool, ACTOR, STEP_UP_SECRET).await;

        let app = as_app(&pool).await;
        let ctx = Ctx {
            pool: &app,
            session_hash: &[1; 32],
        };

        // Run M2 owner workflow actions as the deployed app role.
        let invited = run::<people::Invite>(&ctx, invite("Asha Rao", "asha@example.invalid"))
            .await
            .unwrap();
        let staff_role = run::<roles::Save>(
            &ctx,
            role_input(None, "Staff", &[("leads.view", roles::Level::All)]),
        )
        .await
        .unwrap();
        run::<roles::Assign>(
            &ctx,
            roles::AssignInput {
                person: invited,
                role: staff_role,
                assigned: true,
            },
        )
        .await
        .unwrap();
        run::<role_plugins::SetForRole>(
            &ctx,
            role_plugins::RoleSwitch {
                role_id: staff_role,
                plugin: "leads".to_owned(),
                available: false,
                acknowledged: true,
            },
        )
        .await
        .unwrap();
        view_as::preview(&ctx, invited).await.unwrap();
        erase::set_hold(
            &ctx,
            erase::HoldInput {
                target: invited,
                hold: true,
                reason: "HOLD_REASON_SENTINEL".to_owned(),
            },
        )
        .await
        .unwrap();
        erase::set_hold(
            &ctx,
            erase::HoldInput {
                target: invited,
                hold: false,
                reason: "RELEASE_REASON_SENTINEL".to_owned(),
            },
        )
        .await
        .unwrap();
        run::<Deactivate>(&ctx, invited).await.unwrap();
        erase::erase(
            &ctx,
            &STEP_UP_KEY,
            erase_input(invited, "asha@example.invalid", "ERASURE_REASON_SENTINEL"),
            &current_code(STEP_UP_SECRET),
        )
        .await
        .unwrap();

        // Include a system-actor audit entry targeting TARGET in this company.
        seal_seed(&pool, TARGET, STEP_UP_SECRET).await;
        sqlx::query(
            "INSERT INTO credential (id,created_by,person_id,password_hash)
             VALUES (gen_random_uuid(),$1,$1,'NEVER_LEAK_HASH')",
        )
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
        reset::request(&app, &STEP_UP_KEY, "2@example.invalid")
            .await
            .unwrap();

        let audits_before_read: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(audits_before_read, 10);

        let page = list(&ctx, ActivityQuery::default()).await.unwrap();
        assert!(page.next_before.is_none());
        assert_eq!(page.items.len(), 10);

        // Read must not write any audit row.
        let audits_after_read: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(audits_after_read, 10);

        // Verify expected actions and opaque references, including the erased person and system actor.
        assert_eq!(page.items[0].action, ActivityAction::ResetRequested);
        assert_eq!(page.items[0].actor, ActorRef::System);
        assert_eq!(page.items[0].subject, TARGET);

        let actions_newest_first: Vec<ActivityAction> =
            page.items.iter().map(|entry| entry.action).collect();
        assert_eq!(
            actions_newest_first,
            vec![
                ActivityAction::ResetRequested,
                ActivityAction::PersonErased,
                ActivityAction::PersonDeactivated,
                ActivityAction::PersonHoldChanged,
                ActivityAction::PersonHoldChanged,
                ActivityAction::ViewedAs,
                ActivityAction::PluginRoleChanged,
                ActivityAction::RoleAssigned,
                ActivityAction::RoleSaved,
                ActivityAction::PersonInvited,
            ]
        );
        for entry in &page.items[1..] {
            assert_eq!(entry.actor, ActorRef::Person(ACTOR));
        }
        assert!(
            page.items
                .iter()
                .any(|e| e.action == ActivityAction::PersonErased && e.subject == invited)
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn activity_read_isolates_companies_and_foreign_cursors(pool: PgPool) {
        fixture(&pool).await;
        let owner_role = make_owner(&pool).await;
        grant(&pool).await;
        let other_hash = [9u8; 32];
        let (other_company, other_owner) =
            setup_second_company(&pool, owner_role, other_hash).await;

        let app = as_app(&pool).await;
        let ctx_a = Ctx {
            pool: &app,
            session_hash: &[1; 32],
        };
        let ctx_b = Ctx {
            pool: &app,
            session_hash: &other_hash,
        };

        let person_a = run::<people::Invite>(&ctx_a, invite("Asha", "asha@example.invalid"))
            .await
            .unwrap();
        let person_b = run::<people::Invite>(&ctx_b, invite("Bo", "bo@example.invalid"))
            .await
            .unwrap();

        // System audit entries for Company A vs Company B.
        let sys_a = Uuid::now_v7();
        let sys_b = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO audit_entry (id,created_by,actor_kind,actor,action,subject)
             VALUES ($1,$2,'system',NULL,'core.reset_request',$3),
                    ($4,$2,'system',NULL,'core.reset_request',$5)",
        )
        .bind(sys_a)
        .bind(reset::SYSTEM)
        .bind(person_a)
        .bind(sys_b)
        .bind(person_b)
        .execute(&pool)
        .await
        .unwrap();

        // Edge case: an entry whose actor is in Company A but subject is a person in Company B
        // must not leak across companies.
        let cross_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO audit_entry (id,created_by,actor,action,subject)
             VALUES ($1,$2,$2,'core.view_as',$3)",
        )
        .bind(cross_id)
        .bind(ACTOR)
        .bind(person_b)
        .execute(&pool)
        .await
        .unwrap();

        // System audit entry whose subject is Company B's company UUID must stay isolated to B.
        let sys_company_b = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO audit_entry (id,created_by,actor_kind,actor,action,subject)
             VALUES ($1,$2,'system',NULL,'core.install',$3)",
        )
        .bind(sys_company_b)
        .bind(reset::SYSTEM)
        .bind(other_company)
        .execute(&pool)
        .await
        .unwrap();

        let page_a = list(&ctx_a, ActivityQuery::default()).await.unwrap();
        let ids_a: Vec<Uuid> = page_a.items.iter().map(|e| e.id).collect();
        assert_eq!(page_a.items.len(), 2);
        assert!(ids_a.contains(&sys_a));
        assert!(!ids_a.contains(&sys_b));
        assert!(!ids_a.contains(&cross_id));
        assert!(!ids_a.contains(&sys_company_b));
        assert!(
            page_a
                .items
                .iter()
                .all(|e| e.subject == person_a && e.actor != ActorRef::Person(other_owner))
        );

        let page_b = list(&ctx_b, ActivityQuery::default()).await.unwrap();
        let ids_b: Vec<Uuid> = page_b.items.iter().map(|e| e.id).collect();
        assert_eq!(page_b.items.len(), 3);
        assert!(ids_b.contains(&sys_b));
        assert!(ids_b.contains(&sys_company_b));
        assert!(!ids_b.contains(&sys_a));
        assert!(!ids_b.contains(&cross_id));
        assert!(page_b.items.iter().all(|e| e.subject != person_a));

        // A cursor belonging to Company B is rejected as NotFound for Company A (same as unknown UUID).
        let foreign_cursor = page_b.items[0].id;
        assert_eq!(
            list(
                &ctx_a,
                ActivityQuery {
                    before: Some(foreign_cursor),
                    limit: None,
                },
            )
            .await,
            Err(ActionError::NotFound)
        );
        assert_eq!(
            list(
                &ctx_a,
                ActivityQuery {
                    before: Some(Uuid::now_v7()),
                    limit: None,
                },
            )
            .await,
            Err(ActionError::NotFound)
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn activity_read_redacts_values_snapshots_event_payloads_and_unknown_action_text(
        pool: PgPool,
    ) {
        fixture(&pool).await;
        make_owner(&pool).await;
        sqlx::query("UPDATE person SET name='SENTINEL_PERSON_NAME', email='sentinel-email@example.invalid' WHERE id=$1")
            .bind(ACTOR)
            .execute(&pool)
            .await
            .unwrap();

        let unknown_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO audit_entry (id,created_by,actor,action,subject,before,after)
             VALUES ($1,$2,$2,$3,$4,$5,$6)",
        )
        .bind(unknown_id)
        .bind(ACTOR)
        .bind("evil.free_text: SENTINEL_RAW_ACTION <leak@example.invalid>")
        .bind(TARGET)
        .bind(serde_json::json!({"email": "SENTINEL_BEFORE_VALUE"}))
        .bind(serde_json::json!({"note": "SENTINEL_AFTER_VALUE"}))
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO event (id,created_by,kind,subject,payload)
             VALUES (gen_random_uuid(),$1,'person.updated',$2,$3)",
        )
        .bind(ACTOR)
        .bind(TARGET)
        .bind(serde_json::json!({"secret": "SENTINEL_EVENT_PAYLOAD"}))
        .execute(&pool)
        .await
        .unwrap();

        let app = as_app(&pool).await;
        let ctx = Ctx {
            pool: &app,
            session_hash: &[1; 32],
        };
        let page: ActivityPage = list(&ctx, ActivityQuery::default()).await.unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, unknown_id);
        assert_eq!(page.items[0].actor, ActorRef::Person(ACTOR));
        assert_eq!(page.items[0].action, ActivityAction::Unknown);
        assert_eq!(page.items[0].subject, TARGET);

        let serialized = serde_json::to_string(&page).unwrap();
        let debugged = format!("{page:?}");
        for secret in [
            "SENTINEL_PERSON_NAME",
            "sentinel-email@example.invalid",
            "SENTINEL_RAW_ACTION",
            "leak@example.invalid",
            "evil.free_text",
            "SENTINEL_BEFORE_VALUE",
            "SENTINEL_AFTER_VALUE",
            "SENTINEL_EVENT_PAYLOAD",
        ] {
            assert!(!serialized.contains(secret), "JSON leaked {secret}");
            assert!(!debugged.contains(secret), "Debug leaked {secret}");
        }
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn activity_read_orders_deterministically_and_paginates_stably_under_inserts(
        pool: PgPool,
    ) {
        fixture(&pool).await;
        make_owner(&pool).await;

        // Deterministic UUIDs out of timestamp order to prove primary ordering is `at DESC, id DESC`.
        let u1 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0001);
        let u2 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0005);
        let u3 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0003);
        let u4 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0004);
        let u5 = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0002);

        // Expected order (at DESC, id DESC):
        // u1 (t + 30s) -> u4 (t + 20s, higher id) -> u3 (t + 20s, lower id) -> u5 (t + 10s) -> u2 (t + 0s)
        for (id, action, subject, ts) in [
            (u2, "core.sign_in", ACTOR, "2026-12-20T10:00:00Z"),
            (u5, "core.role_save", ACTOR, "2026-12-20T10:00:10Z"),
            (u3, "core.group_save", ACTOR, "2026-12-20T10:00:20Z"),
            (u4, "core.view_as", TARGET, "2026-12-20T10:00:20Z"),
            (u1, "core.brand_update", ACTOR, "2026-12-20T10:00:30Z"),
        ] {
            sqlx::query(
                "INSERT INTO audit_entry (id,created_by,actor,action,subject,at)
                 VALUES ($1,$2,$2,$3,$4,$5::timestamptz)",
            )
            .bind(id)
            .bind(ACTOR)
            .bind(action)
            .bind(subject)
            .bind(ts)
            .execute(&pool)
            .await
            .unwrap();
        }

        let app = as_app(&pool).await;
        let ctx = Ctx {
            pool: &app,
            session_hash: &[1; 32],
        };

        let p1 = list(
            &ctx,
            ActivityQuery {
                before: None,
                limit: Some(2),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            p1.items.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![u1, u4]
        );
        assert_eq!(p1.next_before, Some(u4));

        // Insert a newer row mid-pagination; page 2 must not duplicate or skip items.
        let newer = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_00ff);
        sqlx::query(
            "INSERT INTO audit_entry (id,created_by,actor,action,subject,at)
             VALUES ($1,$2,$2,'core.sign_out',$2,'2026-12-20T10:01:00Z'::timestamptz)",
        )
        .bind(newer)
        .bind(ACTOR)
        .execute(&pool)
        .await
        .unwrap();

        let p2 = list(
            &ctx,
            ActivityQuery {
                before: p1.next_before,
                limit: Some(2),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            p2.items.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![u3, u5]
        );
        assert_eq!(p2.next_before, Some(u5));

        let p3 = list(
            &ctx,
            ActivityQuery {
                before: p2.next_before,
                limit: Some(2),
            },
        )
        .await
        .unwrap();
        assert_eq!(p3.items.iter().map(|e| e.id).collect::<Vec<_>>(), vec![u2]);
        assert_eq!(p3.next_before, None);

        // Verify default limit bounds a large table and keeps older entries discoverable.
        for i in 0..DEFAULT_LIMIT {
            let id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO audit_entry (id,created_by,actor,action,subject,at)
                 VALUES ($1,$2,$2,'core.sign_in',$2, '2026-12-20T11:00:00Z'::timestamptz + ($3 * interval '1 second'))",
            )
            .bind(id)
            .bind(ACTOR)
            .bind(i as i32)
            .execute(&pool)
            .await
            .unwrap();
        }
        let first_default = list(&ctx, ActivityQuery::default()).await.unwrap();
        assert_eq!(first_default.items.len(), DEFAULT_LIMIT);
        assert!(first_default.next_before.is_some());
        let second_default = list(
            &ctx,
            ActivityQuery {
                before: first_default.next_before,
                limit: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(second_default.items.len(), 6);
        assert!(second_default.next_before.is_none());
        assert_eq!(second_default.items.last().unwrap().id, u2);
    }
}
