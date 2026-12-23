use super::*;
use crate::actions::leave::{Request, RequestInput};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

/// OUTSIDER asks for Monday to Friday leave. OWNER and MATE may decide it (scope all).
async fn setup(pool: &PgPool) -> Uuid {
    fixture(pool, "all").await;
    for person in [OWNER, MATE, OUTSIDER] {
        employee(pool, person).await;
    }
    grant(pool, OUTSIDER, "people.leave", "own").await;
    let annual = leave_type(pool, "Annual").await;
    balance(pool, OUTSIDER, annual, 2027, 10).await;
    run::<Request>(
        &ctx(pool, &OUTSIDER_HASH),
        RequestInput {
            leave_type: annual,
            starts_on: "2027-01-04".into(),
            ends_on: "2027-01-08".into(),
        },
    )
    .await
    .unwrap()
}

fn issue(request: Uuid, approver: Uuid) -> IssueInput {
    IssueInput {
        request,
        approver,
        valid_hours: 24,
    }
}

fn use_it(token: &str, approve: bool) -> UseInput {
    UseInput {
        token: token.into(),
        approve,
    }
}

async fn status(pool: &PgPool, request: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM people_leave_request WHERE id=$1")
        .bind(request)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn unused(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM people_approval_link WHERE used_at IS NULL")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_link_is_issued_stored_only_as_a_hash_and_used_once(pool: PgPool) {
    let request = setup(&pool).await;
    let issued = run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(request, MATE))
        .await
        .unwrap();
    assert_eq!(issued.token.len(), 64);
    let base = event_audit_counts(&pool).await;
    // The token never reaches the database, events or audit trail; only its hash does.
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM people_approval_link WHERE people_approval_link::text LIKE '%'||$1||'%')
              + (SELECT count(*) FROM event WHERE event::text LIKE '%'||$1||'%')
              + (SELECT count(*) FROM audit_entry WHERE audit_entry::text LIKE '%'||$1||'%')",
    )
    .bind(&issued.token)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM people_approval_link")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 32);
    assert_ne!(hex::encode(&stored), issued.token);

    let m = ctx(&pool, &MATE_HASH);
    assert_eq!(
        run::<Use>(&m, use_it(&issued.token, true)).await.unwrap(),
        Decision::Approved
    );
    assert_eq!(status(&pool, request).await, "approved");
    let decided_by: Uuid =
        sqlx::query_scalar("SELECT decided_by FROM people_leave_request WHERE id=$1")
            .bind(request)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(decided_by, MATE);
    assert_eq!(event_audit_counts(&pool).await, (base.0 + 1, base.1 + 1));
    let last: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last, ("leave.decided".to_owned(), request));
    // The second use fails and writes nothing.
    assert_eq!(
        run::<Use>(&m, use_it(&issued.token, false)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(status(&pool, request).await, "approved");
    assert_eq!(event_audit_counts(&pool).await, (base.0 + 1, base.1 + 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_people_racing_with_one_link_decide_exactly_once(pool: PgPool) {
    let request = setup(&pool).await;
    let issued = run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(request, MATE))
        .await
        .unwrap();
    let base = event_audit_counts(&pool).await;
    let m = ctx(&pool, &MATE_HASH);
    let (a, b) = tokio::join!(
        run::<Use>(&m, use_it(&issued.token, true)),
        run::<Use>(&m, use_it(&issued.token, true))
    );
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1);
    assert_eq!(event_audit_counts(&pool).await, (base.0 + 1, base.1 + 1));
    assert_eq!(unused(&pool).await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn expired_unknown_and_someone_elses_links_are_all_not_found_and_stay_unspent(pool: PgPool) {
    let request = setup(&pool).await;
    let issued = run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(request, MATE))
        .await
        .unwrap();
    let base = event_audit_counts(&pool).await;
    // Meant for MATE; OWNER holds the right but is not the named approver.
    assert_eq!(
        run::<Use>(&ctx(&pool, &OWNER_HASH), use_it(&issued.token, true)).await,
        Err(ActionError::NotFound)
    );
    let guess = "ab".repeat(32);
    assert_eq!(
        run::<Use>(&ctx(&pool, &MATE_HASH), use_it(&guess, true)).await,
        Err(ActionError::NotFound)
    );
    for bad in ["", "zz", &issued.token[..63]] {
        assert_eq!(
            run::<Use>(&ctx(&pool, &MATE_HASH), use_it(bad, true)).await,
            Err(ActionError::Invalid)
        );
    }
    sqlx::query(
        "UPDATE people_approval_link SET expires_at = clock_timestamp() - interval '1 second'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run::<Use>(&ctx(&pool, &MATE_HASH), use_it(&issued.token, true)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(status(&pool, request).await, "pending");
    assert_eq!(unused(&pool).await, 1);
    assert_eq!(event_audit_counts(&pool).await, base);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_approver_must_still_hold_authority_when_the_link_is_used(pool: PgPool) {
    let request = setup(&pool).await;
    let issued = run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(request, MATE))
        .await
        .unwrap();
    let base = event_audit_counts(&pool).await;
    let m = ctx(&pool, &MATE_HASH);
    // The grant is withdrawn.
    revoke(&pool, MATE, "people.approve").await;
    assert_eq!(
        run::<Use>(&m, use_it(&issued.token, true)).await,
        Err(ActionError::Denied)
    );
    // The grant comes back, but narrowed to a team that does not include the requester.
    grant(&pool, MATE, "people.approve", "team").await;
    assert_eq!(
        run::<Use>(&m, use_it(&issued.token, true)).await,
        Err(ActionError::Denied)
    );
    // Plugin switched off.
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Use>(&m, use_it(&issued.token, true)).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(status(&pool, request).await, "pending");
    assert_eq!(unused(&pool).await, 1);
    assert_eq!(event_audit_counts(&pool).await, base);
    // With authority restored the same link still works, once.
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    revoke(&pool, MATE, "people.approve").await;
    grant(&pool, MATE, "people.approve", "all").await;
    assert_eq!(
        run::<Use>(&m, use_it(&issued.token, false)).await.unwrap(),
        Decision::Declined
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_request_decided_another_way_leaves_the_link_unspent(pool: PgPool) {
    let request = setup(&pool).await;
    let issued = run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(request, MATE))
        .await
        .unwrap();
    run::<crate::actions::leave::Decide>(
        &ctx(&pool, &OWNER_HASH),
        crate::actions::leave::DecideInput {
            request,
            approve: false,
        },
    )
    .await
    .unwrap();
    let base = event_audit_counts(&pool).await;
    assert_eq!(
        run::<Use>(&ctx(&pool, &MATE_HASH), use_it(&issued.token, true)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(status(&pool, request).await, "declined");
    assert_eq!(unused(&pool).await, 1);
    assert_eq!(event_audit_counts(&pool).await, base);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn issuing_is_refused_outside_scope_for_bad_input_and_decided_requests(pool: PgPool) {
    let request = setup(&pool).await;
    foreign_company(&pool).await;
    let base = event_audit_counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        run::<Issue>(&c, issue(request, OUTSIDER)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Issue>(&c, issue(request, FOREIGN)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Issue>(&c, issue(Uuid::from_u128(9), MATE)).await,
        Err(ActionError::NotFound)
    );
    let mut zero = issue(request, MATE);
    zero.valid_hours = 0;
    assert_eq!(run::<Issue>(&c, zero).await, Err(ActionError::Invalid));
    let mut forever = issue(request, MATE);
    forever.valid_hours = 169;
    assert_eq!(run::<Issue>(&c, forever).await, Err(ActionError::Invalid));
    // An issuer limited to their own scope cannot issue for someone else's request.
    revoke(&pool, MATE, "people.approve").await;
    grant(&pool, MATE, "people.approve", "own").await;
    assert_eq!(
        run::<Issue>(&ctx(&pool, &MATE_HASH), issue(request, OWNER)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(unused(&pool).await, 0);
    assert_eq!(event_audit_counts(&pool).await, base);
    run::<crate::actions::leave::Decide>(
        &c,
        crate::actions::leave::DecideInput {
            request,
            approve: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        run::<Issue>(&c, issue(request, MATE)).await,
        Err(ActionError::Conflict)
    );
}

async fn queued(pool: &PgPool) -> Vec<(Uuid, String, String)> {
    sqlx::query_as("SELECT recipient_id, template, state FROM outbox_message ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn issuing_queues_one_sealed_email_for_the_approver_only(pool: PgPool) {
    let request = setup(&pool).await;
    let issued = run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(request, MATE))
        .await
        .unwrap();
    assert_eq!(
        queued(&pool).await,
        vec![(MATE, "approval_link".to_owned(), "queued".to_owned())]
    );
    // The token and the address are nowhere in the row, in readable form.
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM outbox_message WHERE outbox_message::text LIKE '%'||$1||'%'
                    OR outbox_message::text LIKE '%example.invalid%'
                    OR outbox_message::text LIKE '%Mate%')
              + (SELECT count(*) FROM event WHERE event::text LIKE '%'||$1||'%'
                    OR event::text LIKE '%example.invalid%')
              + (SELECT count(*) FROM audit_entry WHERE audit_entry::text LIKE '%'||$1||'%'
                    OR audit_entry::text LIKE '%example.invalid%')",
    )
    .bind(&issued.token)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT payload_enc FROM outbox_message")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        !sealed
            .windows(issued.token.len())
            .any(|w| w == issued.token.as_bytes())
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_issue_queues_nothing_and_a_failed_queue_leaves_no_link(pool: PgPool) {
    let request = setup(&pool).await;
    let base = event_audit_counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    // Refused before anything is written.
    assert_eq!(
        run::<Issue>(&c, issue(request, OUTSIDER)).await,
        Err(ActionError::Invalid)
    );
    let mut zero = issue(request, MATE);
    zero.valid_hours = 0;
    assert_eq!(run::<Issue>(&c, zero).await, Err(ActionError::Invalid));
    // The link is written first, then the message fails (no address): both roll back.
    sqlx::query("UPDATE person SET email='' WHERE id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Issue>(&c, issue(request, MATE)).await,
        Err(ActionError::Invalid)
    );
    assert!(queued(&pool).await.is_empty());
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM people_approval_link")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(links, 0);
    assert_eq!(event_audit_counts(&pool).await, base);
}
