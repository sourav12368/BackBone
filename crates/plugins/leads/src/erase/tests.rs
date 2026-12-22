use super::*;
use crate::contact_log::{ContactKind, Log, LogInput};
use crate::merge::{Merge, MergeInput};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn counts(pool: &PgPool) -> (i64, i64) {
    (
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='lead.erased'")
            .fetch_one(pool)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='leads.lead_erase'")
            .fetch_one(pool)
            .await
            .unwrap(),
    )
}

async fn log(pool: &PgPool, lead: Uuid, note: &str) {
    run::<Log>(
        &ctx(pool, &OWNER_HASH),
        LogInput {
            lead,
            kind: ContactKind::Call,
            note: note.into(),
            happened_on: None,
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn erasing_removes_every_detail_keeps_the_row_and_closes_an_open_lead(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 3).await;
    log(&pool, lead, "Wants a June date").await;
    let n = run::<Erase>(&ctx(&pool, &OWNER_HASH), EraseInput { lead })
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(counts(&pool).await, (1, 1));
    let row: (String, Option<String>, Option<String>, String, bool, bool) = sqlx::query_as(
        "SELECT name, email, email_norm, status, next_follow_up_on IS NULL, erased_at IS NOT NULL
         FROM leads_lead WHERE id=$1",
    )
    .bind(lead)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (ERASED_NAME.into(), None, None, "lost".into(), true, true)
    );
    let stage_kind: String = sqlx::query_scalar(
        "SELECT s.kind FROM leads_lead l JOIN leads_stage s ON s.id=l.stage_id WHERE l.id=$1",
    )
    .bind(lead)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stage_kind, "lost");
    let note: String = sqlx::query_scalar("SELECT note FROM leads_contact WHERE lead_id=$1")
        .bind(lead)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(note, ERASED_NOTE);
    // Gone from every place a detail could be matched or listed.
    assert!(
        crate::followups::due(&ctx(&pool, &MATE_HASH), 31)
            .await
            .unwrap()
            .is_empty()
    );
    // Erasing again changes nothing and still answers.
    let again = run::<Erase>(&ctx(&pool, &OWNER_HASH), EraseInput { lead })
        .await
        .unwrap();
    assert_eq!(again, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn leads_merged_into_the_erased_one_go_with_it_and_a_merged_one_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let keep = open_lead(&pool, "Ann Keep", MATE, 3).await;
    let gone = open_lead(&pool, "Ann Gone", MATE, 3).await;
    log(&pool, gone, "Rang from her mobile").await;
    run::<Merge>(&ctx(&pool, &OWNER_HASH), MergeInput { keep, merge: gone })
        .await
        .unwrap();
    let refused = run::<Erase>(&ctx(&pool, &OWNER_HASH), EraseInput { lead: gone }).await;
    assert!(matches!(refused, Err(ActionError::Conflict)));
    assert_eq!(counts(&pool).await, (0, 0));
    let n = run::<Erase>(&ctx(&pool, &OWNER_HASH), EraseInput { lead: keep })
        .await
        .unwrap();
    assert_eq!(n, 2);
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM leads_lead WHERE erased_at IS NULL OR name<>$1 OR email IS NOT NULL",
    )
    .bind(ERASED_NAME)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let notes: i64 = sqlx::query_scalar("SELECT count(*) FROM leads_contact WHERE note<>$1")
        .bind(ERASED_NOTE)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(notes, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_foreign_company_and_missing_lead_are_refused_with_no_writes(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let lead = open_lead(&pool, "Ann Example", OWNER, 3).await;
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run::<Erase>(&ctx(&pool, &MATE_HASH), EraseInput { lead }).await,
        Err(ActionError::Denied)
    ));
    assert!(matches!(
        run::<Erase>(
            &ctx(&pool, &OWNER_HASH),
            EraseInput {
                lead: Uuid::from_u128(0x77)
            }
        )
        .await,
        Err(ActionError::NotFound)
    ));
    assert!(
        run::<Erase>(&ctx(&pool, &OUTSIDER_HASH), EraseInput { lead })
            .await
            .is_err()
    );
    assert_eq!(counts(&pool).await, (0, 0));
    let name: String = sqlx::query_scalar("SELECT name FROM leads_lead WHERE id=$1")
        .bind(lead)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Ann Example");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn export_lists_what_is_held_and_shows_nothing_after_erasure(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 3).await;
    log(&pool, lead, "Wants a June date").await;
    let held = export(&ctx(&pool, &OWNER_HASH), lead).await.unwrap();
    assert_eq!(held.leads.len(), 1);
    assert_eq!(held.leads[0].name, "Ann Example");
    assert_eq!(
        held.leads[0].email.as_deref(),
        Some("ann.example@example.invalid")
    );
    assert_eq!(held.contacts.len(), 1);
    assert_eq!(held.contacts[0].note, "Wants a June date");
    run::<Erase>(&ctx(&pool, &OWNER_HASH), EraseInput { lead })
        .await
        .unwrap();
    let after = export(&ctx(&pool, &OWNER_HASH), lead).await.unwrap();
    assert!(after.leads[0].erased);
    assert_eq!(after.leads[0].name, ERASED_NAME);
    assert!(after.leads[0].email.is_none());
    assert_eq!(after.contacts[0].note, ERASED_NOTE);
    // Another company's lead is not found; neither is a lead the scope does not cover.
    assert!(
        export(&ctx(&pool, &OWNER_HASH), Uuid::from_u128(0x77))
            .await
            .is_err()
    );
    assert!(export(&ctx(&pool, &OUTSIDER_HASH), lead).await.is_err());
}
