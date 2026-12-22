use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn project(pool: &PgPool, hash: &'static [u8; 32], name: &str, members: Vec<Uuid>) -> Uuid {
    run::<Save>(
        &ctx(pool, hash),
        ProjectInput {
            id: None,
            name: name.into(),
            starts_on: None,
            ends_on: None,
            members,
        },
    )
    .await
    .unwrap()
}

async fn task(
    pool: &PgPool,
    hash: &'static [u8; 32],
    project: Uuid,
    title: &str,
    assignee: Uuid,
) -> Uuid {
    run::<TaskSave>(
        &ctx(pool, hash),
        TaskInput {
            id: None,
            project,
            title: title.into(),
            assignee,
            due_on: "2027-02-01".into(),
        },
    )
    .await
    .unwrap()
}

async fn set_grant(pool: &PgPool, person: Uuid, capability: &str, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, $2, $3)
         ON CONFLICT (person_id, capability) DO UPDATE SET scope = EXCLUDED.scope",
    )
    .bind(person)
    .bind(capability)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

async fn check_op(
    ctx: &Ctx<'_>,
    task_id: Uuid,
    op: AttachmentOperation,
) -> Result<TaskAttachmentAccess, ActionError> {
    let mut tx = ctx.pool.begin().await.unwrap();
    let res = match op {
        AttachmentOperation::Upload => authorize_task_upload(ctx, task_id, &mut tx).await,
        AttachmentOperation::Download => authorize_task_download(ctx, task_id, &mut tx).await,
        AttachmentOperation::Unlink => authorize_task_unlink(ctx, task_id, &mut tx).await,
    };
    if res.is_ok() {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    res
}

async fn check_attachment(
    ctx: &Ctx<'_>,
    task_id: Uuid,
    op: AttachmentOperation,
) -> Result<TaskAttachmentAccess, ActionError> {
    let mut tx = ctx.pool.begin().await.unwrap();
    let res = authorize_task_attachment(ctx, task_id, op, &mut tx).await;
    if res.is_ok() {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    res
}

async fn counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM event), (SELECT count(*) FROM audit_entry)")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn upload_download_and_unlink_enforce_capabilities_and_current_membership(pool: PgPool) {
    fixture(&pool, "all").await;
    let crew_project = project(&pool, &OWNER_HASH, "Crew job", vec![MATE]).await;
    let crew_task = task(&pool, &OWNER_HASH, crew_project, "Crew task", MATE).await;
    let solo_project = project(&pool, &OWNER_HASH, "Solo job", vec![]).await;
    let solo_task = task(&pool, &OWNER_HASH, solo_project, "Solo task", OWNER).await;

    // `projects.view` only (`own`): download allowed for member; upload/unlink denied.
    set_grant(&pool, OUTSIDER, "projects.view", "own").await;
    let outsider_project = project(&pool, &OWNER_HASH, "Outsider crew", vec![OUTSIDER]).await;
    let outsider_task = task(
        &pool,
        &OWNER_HASH,
        outsider_project,
        "Outsider task",
        OUTSIDER,
    )
    .await;
    set_grant(&pool, OWNER, "projects.edit", "own").await;
    set_grant(&pool, MATE, "projects.edit", "own").await;

    let before = counts(&pool).await;

    let dl = check_op(
        &ctx(&pool, &OUTSIDER_HASH),
        outsider_task,
        AttachmentOperation::Download,
    )
    .await
    .unwrap();
    assert_eq!(
        dl,
        TaskAttachmentAccess {
            company_id: COMPANY,
            project_id: outsider_project,
            task_id: outsider_task,
            actor: OUTSIDER,
            scope: Scope::Own,
        }
    );
    assert_eq!(
        check_op(
            &ctx(&pool, &OUTSIDER_HASH),
            outsider_task,
            AttachmentOperation::Upload,
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        check_op(
            &ctx(&pool, &OUTSIDER_HASH),
            outsider_task,
            AttachmentOperation::Unlink,
        )
        .await,
        Err(ActionError::Denied)
    );

    // `projects.edit` only (`own`): upload and unlink allowed for member; download denied.
    let ul = check_op(
        &ctx(&pool, &MATE_HASH),
        crew_task,
        AttachmentOperation::Upload,
    )
    .await
    .unwrap();
    assert_eq!(
        ul,
        TaskAttachmentAccess {
            company_id: COMPANY,
            project_id: crew_project,
            task_id: crew_task,
            actor: MATE,
            scope: Scope::Own,
        }
    );
    assert_eq!(
        check_op(
            &ctx(&pool, &MATE_HASH),
            crew_task,
            AttachmentOperation::Unlink,
        )
        .await
        .map(|a| a.actor),
        Ok(MATE)
    );
    assert_eq!(
        check_op(
            &ctx(&pool, &MATE_HASH),
            crew_task,
            AttachmentOperation::Download,
        )
        .await,
        Err(ActionError::Denied)
    );

    // Non-members get NotFound across all scopes (`own`, `team`, `all`) and even with SuperAdmin,
    // because current project membership is required in addition to capability.
    set_grant(&pool, MATE, "projects.view", "own").await;
    for scope in ["own", "team", "all"] {
        set_grant(&pool, MATE, "projects.view", scope).await;
        set_grant(&pool, MATE, "projects.edit", scope).await;
        for op in [
            AttachmentOperation::Download,
            AttachmentOperation::Upload,
            AttachmentOperation::Unlink,
        ] {
            assert_eq!(
                check_attachment(&ctx(&pool, &MATE_HASH), solo_task, op).await,
                Err(ActionError::NotFound),
                "expected non-member refusal for scope {scope} and {op:?}"
            );
            // Current member with `team` or `all` scope is allowed.
            assert!(
                check_attachment(&ctx(&pool, &MATE_HASH), crew_task, op)
                    .await
                    .is_ok(),
                "expected member allowance for scope {scope} and {op:?}"
            );
        }
    }

    // Even under `team` scope when MATE shares a team with the task's assignee (`OWNER`) on
    // `outsider_project`, MATE is not a member of `outsider_project` and is refused.
    assert_eq!(counts(&pool).await, before);
    sqlx::query("UPDATE projects_project SET owner_id = $1 WHERE id = $2")
        .bind(OUTSIDER)
        .bind(outsider_project)
        .execute(&pool)
        .await
        .unwrap();
    let owner_assigned_in_outsider_proj = task(
        &pool,
        &OWNER_HASH,
        outsider_project,
        "Assigned to owner",
        OWNER,
    )
    .await;
    let before = counts(&pool).await;
    set_grant(&pool, MATE, "projects.view", "team").await;
    set_grant(&pool, MATE, "projects.edit", "team").await;
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_op(&ctx(&pool, &MATE_HASH), owner_assigned_in_outsider_proj, op).await,
            Err(ActionError::NotFound)
        );
    }

    // `all` scope and SuperAdmin require current project membership too: OWNER is a member of
    // `outsider_project` (added by `Save`), OUTSIDER is not a member of `solo_project`.
    set_grant(&pool, OUTSIDER, "projects.view", "all").await;
    set_grant(&pool, OUTSIDER, "projects.edit", "all").await;
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&ctx(&pool, &OUTSIDER_HASH), solo_task, op).await,
            Err(ActionError::NotFound)
        );
    }

    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Super', true)",
    )
    .bind(role_id)
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert!(
            check_attachment(&ctx(&pool, &OWNER_HASH), outsider_task, op)
                .await
                .is_ok()
        );
    }
    // Removing OWNER from `projects_member` of `outsider_project` revokes SuperAdmin access too.
    sqlx::query("DELETE FROM projects_member WHERE project_id = $1 AND person_id = $2")
        .bind(outsider_project)
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&ctx(&pool, &OWNER_HASH), outsider_task, op).await,
            Err(ActionError::NotFound)
        );
    }

    // Pure authorization checks emit no events or audit entries.
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn recheck_on_each_call_reflects_revoked_membership_across_all_scopes_and_role_deny(
    pool: PgPool,
) {
    fixture(&pool, "team").await;
    set_grant(&pool, MATE, "projects.view", "own").await;
    set_grant(&pool, MATE, "projects.edit", "own").await;
    let p = project(&pool, &OWNER_HASH, "Revocable", vec![MATE]).await;
    let t = task(&pool, &OWNER_HASH, p, "Attachable", MATE).await;

    // 1. Allowed initially across own, team, and all while MATE is a member.
    for scope in ["own", "team", "all"] {
        set_grant(&pool, MATE, "projects.view", scope).await;
        set_grant(&pool, MATE, "projects.edit", scope).await;
        for op in [
            AttachmentOperation::Upload,
            AttachmentOperation::Download,
            AttachmentOperation::Unlink,
        ] {
            assert!(
                check_op(&ctx(&pool, &MATE_HASH), t, op).await.is_ok(),
                "expected allowed for member under scope {scope} and {op:?}"
            );
        }
    }

    // 2. Revoking project membership via project_save immediately refuses on recheck even with
    // `team` and `all` scopes across all three operations (e.g. before publish).
    run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        ProjectInput {
            id: Some(p),
            name: "Revocable".into(),
            starts_on: None,
            ends_on: None,
            members: vec![],
        },
    )
    .await
    .unwrap();
    for scope in ["own", "team", "all"] {
        set_grant(&pool, MATE, "projects.view", scope).await;
        set_grant(&pool, MATE, "projects.edit", scope).await;
        for op in [
            AttachmentOperation::Upload,
            AttachmentOperation::Download,
            AttachmentOperation::Unlink,
        ] {
            assert_eq!(
                check_attachment(&ctx(&pool, &MATE_HASH), t, op).await,
                Err(ActionError::NotFound),
                "expected NotFound after revocation under scope {scope} and {op:?}"
            );
        }
    }

    // 3. Re-add member, then verify two calls in the same caller transaction work even after
    // prior queries and immediately reflect a membership deletion inside that transaction.
    run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        ProjectInput {
            id: Some(p),
            name: "Revocable".into(),
            starts_on: None,
            ends_on: None,
            members: vec![MATE],
        },
    )
    .await
    .unwrap();
    {
        let mate_ctx = ctx(&pool, &MATE_HASH);
        let mut tx = pool.begin().await.unwrap();
        let _prior: i64 = sqlx::query_scalar("SELECT count(*) FROM projects_task")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert!(authorize_task_upload(&mate_ctx, t, &mut tx).await.is_ok());
        assert!(authorize_task_download(&mate_ctx, t, &mut tx).await.is_ok());
        sqlx::query("DELETE FROM projects_member WHERE project_id = $1 AND person_id = $2")
            .bind(p)
            .bind(MATE)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            authorize_task_upload(&mate_ctx, t, &mut tx).await,
            Err(ActionError::NotFound)
        );
        assert_eq!(
            authorize_task_unlink(&mate_ctx, t, &mut tx).await,
            Err(ActionError::NotFound)
        );
        assert_eq!(
            authorize_task_download(&mate_ctx, t, &mut tx).await,
            Err(ActionError::NotFound)
        );
        tx.rollback().await.unwrap();
    }

    // 4. Concurrent membership revocation (holding projects_project FOR UPDATE as project_save
    // does) blocks authorization under FOR SHARE OF t, p and sees the revocation before
    // returning, so revocation cannot race publication.
    set_grant(&pool, MATE, "projects.view", "all").await;
    set_grant(&pool, MATE, "projects.edit", "all").await;
    let mut revoke_tx = pool.begin().await.unwrap();
    let _locked: Uuid =
        sqlx::query_scalar("SELECT owner_id FROM projects_project WHERE id = $1 FOR UPDATE")
            .bind(p)
            .fetch_one(&mut *revoke_tx)
            .await
            .unwrap();
    sqlx::query("DELETE FROM projects_member WHERE project_id = $1 AND person_id = $2")
        .bind(p)
        .bind(MATE)
        .execute(&mut *revoke_tx)
        .await
        .unwrap();
    let pool_clone = pool.clone();
    let auth_handle = tokio::spawn(async move {
        let mate_ctx = ctx(&pool_clone, &MATE_HASH);
        check_op(&mate_ctx, t, AttachmentOperation::Upload).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!auth_handle.is_finished());
    revoke_tx.commit().await.unwrap();
    assert_eq!(auth_handle.await.unwrap(), Err(ActionError::NotFound));

    // Re-add MATE for role_deny checks below.
    run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        ProjectInput {
            id: Some(p),
            name: "Revocable".into(),
            starts_on: None,
            ends_on: None,
            members: vec![MATE],
        },
    )
    .await
    .unwrap();

    // 5. role_deny overrides grants immediately: denying projects.edit blocks upload/unlink,
    // while denying projects.view blocks download, upload, and unlink.
    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Worker', false)",
    )
    .bind(role_id)
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(MATE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_deny (id, created_by, role_id, capability, source)
         VALUES ($1, $2, $3, 'projects.edit', 'grid')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        check_op(&ctx(&pool, &MATE_HASH), t, AttachmentOperation::Download)
            .await
            .is_ok()
    );
    assert_eq!(
        check_op(&ctx(&pool, &MATE_HASH), t, AttachmentOperation::Upload).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        check_op(&ctx(&pool, &MATE_HASH), t, AttachmentOperation::Unlink).await,
        Err(ActionError::Denied)
    );

    sqlx::query(
        "INSERT INTO role_deny (id, created_by, role_id, capability, source)
         VALUES ($1, $2, $3, 'projects.view', 'owner_switch')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_op(&ctx(&pool, &MATE_HASH), t, AttachmentOperation::Download).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn absent_cross_company_inaccessible_and_plugin_states_return_expected_refusals(
    pool: PgPool,
) {
    fixture(&pool, "all").await;
    set_grant(&pool, OWNER, "projects.view", "all").await;
    set_grant(&pool, MATE, "projects.view", "all").await;
    set_grant(&pool, MATE, "projects.edit", "all").await;

    let solo_project = project(&pool, &OWNER_HASH, "Solo", vec![]).await;
    let inaccessible_task = task(&pool, &OWNER_HASH, solo_project, "Private", OWNER).await;
    let absent_task = Uuid::from_u128(0xdead_beef);

    foreign_company(&pool).await;
    let foreign_task = Uuid::from_u128(0xf1);
    sqlx::query(
        "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on)
         VALUES ($1, $2, $3, $2, 'Foreign task', '2027-02-01')",
    )
    .bind(foreign_task)
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();

    // Absent, cross-company (even under Scope::All), and inaccessible same-company tasks
    // (including non-member with Scope::All) all yield the exact same refusal: ActionError::NotFound.
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        for target in [absent_task, foreign_task] {
            assert_eq!(
                check_attachment(&ctx(&pool, &OWNER_HASH), target, op).await,
                Err(ActionError::NotFound)
            );
        }
        for target in [absent_task, foreign_task, inaccessible_task] {
            assert_eq!(
                check_attachment(&ctx(&pool, &MATE_HASH), target, op).await,
                Err(ActionError::NotFound)
            );
        }
    }

    // Nil task ID is Invalid.
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&ctx(&pool, &OWNER_HASH), Uuid::nil(), op).await,
            Err(ActionError::Invalid)
        );
    }

    // Unknown session, expired session, inactive person, and anonymized person are Denied.
    static UNKNOWN_HASH: [u8; 32] = [0xaa; 32];
    static EXPIRED_HASH: [u8; 32] = [0xab; 32];
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES (gen_random_uuid(), $1, $1, $2, now() - interval '1 minute')",
    )
    .bind(OWNER)
    .bind(&EXPIRED_HASH[..])
    .execute(&pool)
    .await
    .unwrap();
    for bad_ctx in [ctx(&pool, &UNKNOWN_HASH), ctx(&pool, &EXPIRED_HASH)] {
        assert_eq!(
            check_op(&bad_ctx, inaccessible_task, AttachmentOperation::Download).await,
            Err(ActionError::Denied)
        );
    }
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_op(
            &ctx(&pool, &OWNER_HASH),
            inaccessible_task,
            AttachmentOperation::Upload,
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_op(
            &ctx(&pool, &OWNER_HASH),
            inaccessible_task,
            AttachmentOperation::Download,
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET status = 'active', anonymized_at = NULL WHERE id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();

    // Disabled plugin row -> PluginDisabled.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&ctx(&pool, &OWNER_HASH), inaccessible_task, op).await,
            Err(ActionError::PluginDisabled)
        );
    }

    // Missing plugin_state row -> PluginDisabled.
    sqlx::query("DELETE FROM plugin_state WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&ctx(&pool, &OWNER_HASH), inaccessible_task, op).await,
            Err(ActionError::PluginDisabled)
        );
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn attachment_authorization_runs_under_deployed_app_grants(pool: PgPool) {
    fixture(&pool, "own").await;
    set_grant(&pool, OWNER, "projects.view", "all").await;
    set_grant(&pool, OWNER, "projects.edit", "all").await;
    set_grant(&pool, MATE, "projects.view", "all").await;
    set_grant(&pool, MATE, "projects.edit", "all").await;

    let crew_project = project(&pool, &OWNER_HASH, "Crew", vec![MATE]).await;
    let crew_task = task(&pool, &OWNER_HASH, crew_project, "Shared", MATE).await;
    let solo_project = project(&pool, &OWNER_HASH, "Solo", vec![]).await;
    let solo_task = task(&pool, &OWNER_HASH, solo_project, "Private", OWNER).await;

    foreign_company(&pool).await;
    let foreign_task = Uuid::from_u128(0xf2);
    sqlx::query(
        "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on)
         VALUES ($1, $2, $3, $2, 'Foreign', '2027-02-01')",
    )
    .bind(foreign_task)
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let absent_task = Uuid::from_u128(0xdead_c0de);

    let app = as_app(&pool).await;
    let app_owner = ctx(&app, &OWNER_HASH);
    let app_mate = ctx(&app, &MATE_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Accepted under app role.
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&app_mate, crew_task, op)
                .await
                .map(|a| a.company_id),
            Ok(COMPANY)
        );
    }

    // Absent, foreign, and inaccessible tasks (even under Scope::All) return NotFound under app role.
    for target in [absent_task, foreign_task, solo_task] {
        assert_eq!(
            check_op(&app_mate, target, AttachmentOperation::Download).await,
            Err(ActionError::NotFound)
        );
    }
    assert_eq!(
        check_op(&app_owner, foreign_task, AttachmentOperation::Upload).await,
        Err(ActionError::NotFound)
    );

    // Missing capability returns Denied under app role.
    assert_eq!(
        check_op(&app_outsider, crew_task, AttachmentOperation::Download).await,
        Err(ActionError::Denied)
    );

    // Revoked membership immediately returns NotFound under app role even with `all` scope.
    sqlx::query("DELETE FROM projects_member WHERE project_id = $1 AND person_id = $2")
        .bind(crew_project)
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    for op in [
        AttachmentOperation::Download,
        AttachmentOperation::Upload,
        AttachmentOperation::Unlink,
    ] {
        assert_eq!(
            check_attachment(&app_mate, crew_task, op).await,
            Err(ActionError::NotFound)
        );
    }

    // Disabled and missing plugin_state return PluginDisabled under app role.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_op(&app_owner, solo_task, AttachmentOperation::Upload).await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::query("DELETE FROM plugin_state WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_op(&app_owner, solo_task, AttachmentOperation::Download).await,
        Err(ActionError::PluginDisabled)
    );
}
