use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

/// Monday 4 January 2027 to Friday 8 January 2027, with Wednesday a GB holiday: 4 working days.
const MON: &str = "2027-01-04";
const FRI: &str = "2027-01-08";

fn ask(leave_type: Uuid, from: &str, to: &str) -> RequestInput {
    RequestInput {
        leave_type,
        starts_on: from.into(),
        ends_on: to.into(),
    }
}

/// MATE and OUTSIDER are staff with ten days of annual leave in 2027.
async fn setup(pool: &PgPool, scope: &str) -> Uuid {
    fixture(pool, scope).await;
    for person in [OWNER, MATE, OUTSIDER] {
        employee(pool, person).await;
    }
    grant(pool, OUTSIDER, "people.leave", "own").await;
    let annual = leave_type(pool, "Annual").await;
    for person in [OWNER, MATE, OUTSIDER] {
        balance(pool, person, annual, 2027, 10).await;
    }
    holiday(pool, "GB", "2027-01-06").await;
    annual
}

async fn status(pool: &PgPool, id: Uuid) -> (String, Option<Uuid>, i32) {
    sqlx::query_as("SELECT status,decided_by,days FROM people_leave_request WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn requests(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM people_leave_request")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_request_counts_weekdays_less_the_countrys_holidays(pool: PgPool) {
    let annual = setup(&pool, "own").await;
    let id = run::<Request>(&ctx(&pool, &MATE_HASH), ask(annual, MON, FRI))
        .await
        .unwrap();
    assert_eq!(status(&pool, id).await, ("pending".into(), None, 4));
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    let event: (String, Uuid) = sqlx::query_as("SELECT kind,subject FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(event, ("leave.requested".to_owned(), id));
    let audit: (Uuid, String) = sqlx::query_as("SELECT actor,action FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit, (MATE, "people.leave_request".to_owned()));
    // A profile in another country uses that country's holidays: nothing falls on Wednesday.
    sqlx::query("UPDATE people_employee SET country='IE' WHERE person_id=$1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    let ie = run::<Request>(&ctx(&pool, &OUTSIDER_HASH), ask(annual, MON, FRI))
        .await
        .unwrap();
    assert_eq!(status(&pool, ie).await.2, 5);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refused_requests_write_nothing(pool: PgPool) {
    let annual = setup(&pool, "own").await;
    let c = ctx(&pool, &MATE_HASH);
    run::<Request>(&c, ask(annual, MON, FRI)).await.unwrap(); // 4 of 10 days
    let before = (event_audit_counts(&pool).await, requests(&pool).await);
    // Overlap, too many days, no balance for the year, weekend only, bad range, crossing a year.
    assert_eq!(
        run::<Request>(&c, ask(annual, "2027-01-08", "2027-01-12")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Request>(&c, ask(annual, "2027-02-01", "2027-02-12")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Request>(&c, ask(annual, "2028-01-03", "2028-01-04")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Request>(&c, ask(annual, "2027-01-09", "2027-01-10")).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Request>(&c, ask(annual, FRI, MON)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Request>(&c, ask(annual, "2027-12-30", "2028-01-04")).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Request>(&c, ask(Uuid::from_u128(7), "2027-02-01", "2027-02-02")).await,
        Err(ActionError::NotFound)
    );
    // A person with no profile, an ended profile and no capability.
    sqlx::query("DELETE FROM people_leave_balance WHERE person_id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM people_employee WHERE person_id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Request>(
            &ctx(&pool, &OWNER_HASH),
            ask(annual, "2027-02-01", "2027-02-02")
        )
        .await,
        Err(ActionError::NotFound)
    );
    sqlx::query("UPDATE people_employee SET end_date='2020-02-01' WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Request>(&c, ask(annual, "2027-03-01", "2027-03-02")).await,
        Err(ActionError::Denied)
    );
    revoke(&pool, MATE, "people.leave").await;
    assert_eq!(
        run::<Request>(&c, ask(annual, "2027-03-01", "2027-03-02")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        (event_audit_counts(&pool).await, requests(&pool).await),
        before
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_simultaneous_requests_cannot_both_fit_the_allowance(pool: PgPool) {
    let annual = setup(&pool, "own").await;
    sqlx::query("UPDATE people_leave_balance SET allowance_days=6 WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let c = ctx(&pool, &MATE_HASH);
    // Five working days each, six available.
    let (a, b) = tokio::join!(
        run::<Request>(&c, ask(annual, "2027-02-01", "2027-02-05")),
        run::<Request>(&c, ask(annual, "2027-03-01", "2027-03-05"))
    );
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1);
    assert_eq!(requests(&pool).await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_balance_is_set_within_scope_and_never_below_what_is_committed(pool: PgPool) {
    let annual = setup(&pool, "team").await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let set = |person, days| BalanceInput {
        person,
        leave_type: annual,
        year: 2027,
        allowance_days: days,
    };
    let id = run::<BalanceSet>(&c, set(MATE, 12)).await.unwrap();
    let allowance: i32 =
        sqlx::query_scalar("SELECT allowance_days FROM people_leave_balance WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(allowance, 12);
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    // A first balance for a new year is a new row.
    let mut next = set(MATE, 20);
    next.year = 2028;
    assert_ne!(run::<BalanceSet>(&c, next).await.unwrap(), id);
    run::<Request>(&ctx(&pool, &MATE_HASH), ask(annual, MON, FRI))
        .await
        .unwrap(); // 4 days
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<BalanceSet>(&c, set(MATE, 3)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<BalanceSet>(&c, set(OUTSIDER, 3)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<BalanceSet>(&c, set(FOREIGN, 3)).await,
        Err(ActionError::NotFound)
    );
    let mut foreign_type = set(MATE, 3);
    foreign_type.leave_type = Uuid::from_u128(0x77);
    assert_eq!(
        run::<BalanceSet>(&c, foreign_type).await,
        Err(ActionError::NotFound)
    );
    let mut year = set(MATE, 3);
    year.year = 1999;
    assert_eq!(run::<BalanceSet>(&c, year).await, Err(ActionError::Invalid));
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_manager_decides_once_and_never_their_own_or_an_outsiders_request(pool: PgPool) {
    let annual = setup(&pool, "team").await;
    let mate = run::<Request>(&ctx(&pool, &MATE_HASH), ask(annual, MON, FRI))
        .await
        .unwrap();
    let own = run::<Request>(
        &ctx(&pool, &OWNER_HASH),
        ask(annual, "2027-02-01", "2027-02-02"),
    )
    .await
    .unwrap();
    let outside = run::<Request>(&ctx(&pool, &OUTSIDER_HASH), ask(annual, MON, MON))
        .await
        .unwrap();
    let before = event_audit_counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let decide = |request, approve| DecideInput { request, approve };
    assert_eq!(
        run::<Decide>(&c, decide(own, true)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Decide>(&c, decide(outside, true)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Decide>(&c, decide(Uuid::from_u128(3), true)).await,
        Err(ActionError::NotFound)
    );
    // A person with a team-wide view of leave but no approval right cannot decide.
    revoke(&pool, MATE, "people.approve").await;
    assert_eq!(
        run::<Decide>(&ctx(&pool, &MATE_HASH), decide(own, true)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, before);

    assert_eq!(
        run::<Decide>(&c, decide(mate, true)).await.unwrap(),
        Decision::Approved
    );
    assert_eq!(
        status(&pool, mate).await,
        ("approved".into(), Some(OWNER), 4)
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
    let event: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(event, ("leave.decided".to_owned(), mate));
    // Final: a decided request cannot be decided again, either way.
    assert_eq!(
        run::<Decide>(&c, decide(mate, false)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(status(&pool, mate).await.0, "approved");
    let _ = (own, outside);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn declining_frees_the_days_and_approval_is_checked_against_the_allowance(pool: PgPool) {
    let annual = setup(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let m = ctx(&pool, &MATE_HASH);
    sqlx::query("UPDATE people_leave_balance SET allowance_days=4 WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let first = run::<Request>(&m, ask(annual, MON, FRI)).await.unwrap();
    assert_eq!(
        run::<Request>(&m, ask(annual, "2027-02-01", "2027-02-01")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Decide>(
            &c,
            DecideInput {
                request: first,
                approve: false
            }
        )
        .await
        .unwrap(),
        Decision::Declined
    );
    assert_eq!(status(&pool, first).await.0, "declined");
    run::<Request>(&m, ask(annual, "2027-02-01", "2027-02-01"))
        .await
        .unwrap();
    // Lowering the allowance behind a pending request's back is caught at approval.
    let big = run::<Request>(&m, ask(annual, "2027-03-01", "2027-03-03"))
        .await
        .unwrap();
    sqlx::query("UPDATE people_leave_balance SET allowance_days=2 WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<Decide>(
            &c,
            DecideInput {
                request: big,
                approve: true
            }
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(status(&pool, big).await.0, "pending");
    assert_eq!(event_audit_counts(&pool).await, before);
}
