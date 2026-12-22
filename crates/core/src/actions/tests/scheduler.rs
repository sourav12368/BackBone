use super::*;
use crate::actions::scheduler::{self, Delegation, SCHEDULED_ACTIONS};
use serde::Deserialize;

const CO1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_0101);
const CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_0202);
const BOSS: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_1101);
const MATE: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_1102);
const FOREIGN: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_2201);
const DUTY: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_3301);
const PROJECT: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0003_4401);
const BOSS_TOKEN: [u8; 32] = [0x51; 32];
const MATE_TOKEN: [u8; 32] = [0x52; 32];

#[derive(Deserialize)]
struct DelegateInput {
    revision: i32,
    assignee: Uuid,
}
impl Validate for DelegateInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// A session action that records an explicit go-ahead, as a duty save will.
struct Delegate;
impl Action for Delegate {
    const NAME: &'static str = "my_work.delegate_probe";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DelegateInput;
    type Output = ();
    async fn authorize(
        a: &Access,
        _: &DelegateInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        input: DelegateInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        scheduler::delegate(
            access,
            tx,
            "my_work",
            DUTY,
            input.revision,
            PROJECT,
            input.assignee,
        )
        .await?;
        Ok(((), vec![]))
    }
}

#[derive(Deserialize)]
struct Nothing;
impl Validate for Nothing {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// A session action that withdraws it.
struct Withdraw;
impl Action for Withdraw {
    const NAME: &'static str = "my_work.withdraw_probe";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Nothing;
    type Output = bool;
    async fn authorize(a: &Access, _: &Nothing, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        _: Nothing,
        tx: &mut Tx<'_>,
    ) -> Result<(bool, Vec<Event>), ActionError> {
        Ok((
            scheduler::revoke(access, tx, "my_work", DUTY).await?,
            vec![],
        ))
    }
}

macro_rules! scheduled_probe {
    ($name:ident, $action:literal) => {
        struct $name;
        impl Action for $name {
            const NAME: &'static str = $action;
            const CAPABILITY: &'static str = "projects.edit";
            const AUTHORITY: AuthorityKind = AuthorityKind::Scheduled;
            const CHANGES_ACCESS: bool = false;
            type Input = Nothing;
            type Output = Uuid;
            async fn authorize(
                a: &Access,
                _: &Nothing,
                _: &mut Tx<'_>,
            ) -> Result<Scope, ActionError> {
                Ok(a.scope.min(Scope::Own))
            }
            async fn execute(
                access: &Access,
                _: Nothing,
                _: &mut Tx<'_>,
            ) -> Result<(Uuid, Vec<Event>), ActionError> {
                Ok((
                    access.actor,
                    vec![Event {
                        kind: "duty.occurred",
                        subject: DUTY,
                    }],
                ))
            }
        }
    };
}
scheduled_probe!(Occurrence, "my_work.duty_occurrence");
scheduled_probe!(Rogue, "my_work.something_else");

async fn seed(pool: &PgPool) {
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();
    for (company, who, name) in [(CO1, BOSS, "One"), (CO2, FOREIGN, "Two")] {
        sqlx::query(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ($1,$2,$3,'UTC','GBP',1,'GB')",
        )
        .bind(company)
        .bind(who)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    }
    for (person, company, email) in [
        (BOSS, CO1, "boss@example.invalid"),
        (MATE, CO1, "mate@example.invalid"),
        (FOREIGN, CO2, "foreign@example.invalid"),
    ] {
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ($1,$2,$1,'Synthetic',$3,'active')",
        )
        .bind(person)
        .bind(company)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();
    }
    for (person, token) in [(BOSS, &BOSS_TOKEN), (MATE, &MATE_TOKEN)] {
        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
        )
        .bind(person)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();
    }
    for capability in ["projects.edit"] {
        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,$2,'own')",
        )
        .bind(BOSS)
        .bind(capability)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'my_work',true),(gen_random_uuid(),$1,'projects',true)",
    )
    .bind(BOSS)
    .execute(pool)
    .await
    .unwrap();
}

fn boss<'a>(pool: &'a PgPool) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: &BOSS_TOKEN,
    }
}

async fn counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn go_ahead(pool: &PgPool, revision: i32) -> Delegation {
    run::<Delegate>(
        &boss(pool),
        DelegateInput {
            revision,
            assignee: MATE,
        },
    )
    .await
    .unwrap();
    Delegation::live(pool, "my_work", DUTY)
        .await
        .unwrap()
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_delegated_run_acts_as_the_delegator_with_one_event_and_one_audit_entry(pool: PgPool) {
    seed(&pool).await;
    let delegation = go_ahead(&pool, 1).await;
    assert_eq!(delegation.delegator(), BOSS);
    assert_eq!(
        (
            delegation.revision(),
            delegation.project(),
            delegation.assignee()
        ),
        (1, PROJECT, MATE)
    );
    let before = counts(&pool).await;
    let actor = run_scheduled::<Occurrence>(&pool, &delegation, Nothing)
        .await
        .unwrap();
    assert_eq!(actor, BOSS);
    assert_eq!(counts(&pool).await, (before.0 + 1, before.1 + 1));
    let (who, kind, action): (Uuid, String, String) = sqlx::query_as(
        "SELECT a.actor, a.actor_kind, a.action FROM audit_entry a
         WHERE a.action='my_work.duty_occurrence'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (who, kind.as_str(), action.as_str()),
        (BOSS, "person", "my_work.duty_occurrence")
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn refusals_write_nothing(pool: PgPool) {
    seed(&pool).await;
    let delegation = go_ahead(&pool, 1).await;
    let before = counts(&pool).await;

    // Only the two named operations may run as the scheduler.
    assert_eq!(
        run_scheduled::<Rogue>(&pool, &delegation, Nothing).await,
        Err(ActionError::Denied)
    );
    // A session action cannot take the scheduled path, and a scheduled one needs a delegation.
    assert_eq!(
        run_scheduled::<Withdraw>(&pool, &delegation, Nothing).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Occurrence>(&boss(&pool), Nothing).await,
        Err(ActionError::Denied)
    );

    // The delegator's grant is revoked.
    sqlx::query("UPDATE person_grant SET scope='own' WHERE person_id=$1")
        .bind(BOSS)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1")
        .bind(BOSS)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_scheduled::<Occurrence>(&pool, &delegation, Nothing).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_changed_duty_a_withdrawn_go_ahead_or_a_second_go_ahead_ends_the_old_one(pool: PgPool) {
    seed(&pool).await;
    let first = go_ahead(&pool, 1).await;
    let before = counts(&pool).await;
    // The duty changed: a new go-ahead for revision 2 replaces the first.
    let second = go_ahead(&pool, 2).await;
    assert_ne!(first.id(), second.id());
    assert_eq!(
        run_scheduled::<Occurrence>(&pool, &first, Nothing).await,
        Err(ActionError::Denied)
    );
    assert!(
        run_scheduled::<Occurrence>(&pool, &second, Nothing)
            .await
            .is_ok()
    );
    // Withdrawn.
    assert!(run::<Withdraw>(&boss(&pool), Nothing).await.unwrap());
    assert_eq!(
        run_scheduled::<Occurrence>(&pool, &second, Nothing).await,
        Err(ActionError::Denied)
    );
    assert!(
        Delegation::live(&pool, "my_work", DUTY)
            .await
            .unwrap()
            .is_none()
    );
    // One occurrence ran, plus the two delegations and one withdrawal each wrote their own audit.
    let after = counts(&pool).await;
    assert_eq!(after.0, before.0 + 1);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn an_inactive_delegator_a_foreign_assignee_and_a_switched_off_plugin_stop_the_run(
    pool: PgPool,
) {
    seed(&pool).await;
    // An assignee from another company is not found, and nothing is stored.
    assert_eq!(
        run::<Delegate>(
            &boss(&pool),
            DelegateInput {
                revision: 1,
                assignee: FOREIGN
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert!(
        Delegation::live(&pool, "my_work", DUTY)
            .await
            .unwrap()
            .is_none()
    );
    // A person without the grant cannot hand out a go-ahead through the action.
    let mate = Ctx {
        pool: &pool,
        session_hash: &MATE_TOKEN,
    };
    assert_eq!(
        run::<Delegate>(
            &mate,
            DelegateInput {
                revision: 1,
                assignee: MATE
            }
        )
        .await,
        Err(ActionError::Denied)
    );

    let delegation = go_ahead(&pool, 1).await;
    let before = counts(&pool).await;
    for plugin in ["my_work", "projects"] {
        sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin=$1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            run_scheduled::<Occurrence>(&pool, &delegation, Nothing).await,
            Err(ActionError::PluginDisabled),
            "{plugin}"
        );
        sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin=$1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(BOSS)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_scheduled::<Occurrence>(&pool, &delegation, Nothing).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[test]
fn exactly_two_operations_may_run_as_the_scheduler() {
    assert_eq!(SCHEDULED_ACTIONS.len(), 2);
    assert!(SCHEDULED_ACTIONS.contains(&"my_work.duty_occurrence"));
    assert!(SCHEDULED_ACTIONS.contains(&"projects.task_create_scheduled"));
}
