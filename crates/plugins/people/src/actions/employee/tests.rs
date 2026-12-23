use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

const SENTINEL: &str = "ZZ-SENTINEL-9";

fn input(person: Uuid) -> EmployeeInput {
    EmployeeInput {
        person,
        job_title: "Bookkeeper".into(),
        manager: Some(OWNER),
        country: Some("IE".into()),
        start_date: "2026-02-02".into(),
    }
}

async fn profiles(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM people_employee")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn last_event(pool: &PgPool) -> (String, Uuid) {
    sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_creates_then_updates_a_profile_with_one_event_and_audit_each(pool: PgPool) {
    fixture(&pool, "team").await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input(MATE))
        .await
        .unwrap();
    let row: (Uuid, String, Option<Uuid>, Option<String>, String) = sqlx::query_as(
        "SELECT person_id,job_title,manager_id,country::text,start_date::text FROM people_employee WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            MATE,
            "Bookkeeper".into(),
            Some(OWNER),
            Some("IE".into()),
            "2026-02-02".into()
        )
    );
    assert_eq!(last_event(&pool).await, ("employee.joined".to_owned(), id));
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    let audits: Vec<(Uuid, String)> = sqlx::query_as("SELECT actor,action FROM audit_entry")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(audits, [(OWNER, "people.employee_save".to_owned())]);

    let mut again = input(MATE);
    again.job_title = "Senior bookkeeper".into();
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), again).await.unwrap(),
        id
    );
    assert_eq!(profiles(&pool).await, 1);
    assert_eq!(last_event(&pool).await, ("employee.updated".to_owned(), id));
    assert_eq!(event_audit_counts(&pool).await, (2, 2));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_person_outside_the_team_another_company_and_bad_input_are_refused_without_writing(
    pool: PgPool,
) {
    fixture(&pool, "team").await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<Save>(&c, input(OUTSIDER)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Save>(&c, input(FOREIGN)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Save>(&c, input(LEFT)).await,
        Err(ActionError::NotFound)
    );
    let mut foreign_manager = input(MATE);
    foreign_manager.manager = Some(FOREIGN);
    assert_eq!(
        run::<Save>(&c, foreign_manager).await,
        Err(ActionError::NotFound)
    );
    let mut bad = [input(MATE), input(MATE), input(MATE), input(MATE)];
    bad[0].job_title = " ".into();
    bad[1].country = Some("gb".into());
    bad[2].start_date = "2026-13-01".into();
    bad[3].manager = Some(MATE);
    for b in bad {
        assert_eq!(run::<Save>(&c, b).await, Err(ActionError::Invalid));
    }
    // Own scope cannot reach a team mate.
    revoke(&pool, OWNER, "people.edit").await;
    grant(&pool, OWNER, "people.edit", "own").await;
    assert_eq!(run::<Save>(&c, input(MATE)).await, Err(ActionError::Denied));
    assert_eq!(profiles(&pool).await, 0);
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_switched_off_plugin_refuses_the_action(pool: PgPool) {
    fixture(&pool, "all").await;
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), input(MATE)).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(profiles(&pool).await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn ending_employment_records_the_last_day_once(pool: PgPool) {
    fixture(&pool, "team").await;
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<Save>(&c, input(MATE)).await.unwrap();
    let end = |d: &str| EndInput {
        person: MATE,
        end_date: d.into(),
    };
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<End>(&c, end("2026-01-01")).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<End>(
            &c,
            EndInput {
                person: OUTSIDER,
                end_date: "2026-06-30".into()
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    assert_eq!(run::<End>(&c, end("2026-06-30")).await.unwrap(), id);
    assert_eq!(last_event(&pool).await, ("employee.left".to_owned(), id));
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
    assert_eq!(
        run::<End>(&c, end("2026-07-31")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
}

fn identity(person: Uuid) -> IdentityInput {
    IdentityInput {
        person,
        id_number: Some(format!("A1234567-{SENTINEL}")),
        national_insurance: Some("QQ 12 34 56 C".into()),
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn identity_fields_are_sealed_revealed_to_the_holder_and_kept_out_of_events_and_audit(
    pool: PgPool,
) {
    fixture(&pool, "team").await;
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<Save>(&c, input(MATE)).await.unwrap();
    assert_eq!(run::<IdentitySet>(&c, identity(MATE)).await.unwrap(), id);
    assert_eq!(last_event(&pool).await, ("identity.changed".to_owned(), id));

    let (sealed, ni): (Vec<u8>, Vec<u8>) = sqlx::query_as(
        "SELECT id_number_enc, national_insurance_enc FROM people_employee WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    for blob in [&sealed, &ni] {
        assert!(!String::from_utf8_lossy(blob).contains("SENTINEL"));
        assert!(!String::from_utf8_lossy(blob).contains("1234"));
    }
    // The raw dump of the whole table never holds the plaintext.
    let dump: String = sqlx::query_scalar("SELECT people_employee::text FROM people_employee")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!dump.contains("SENTINEL") && !dump.contains("QQ 12"));

    let shown = run::<IdentityReveal>(
        &c,
        RevealInput {
            person: MATE,
            field: Field::IdNumber,
        },
    )
    .await
    .unwrap();
    assert_eq!(shown.value, format!("A1234567-{SENTINEL}"));
    assert_eq!(
        last_event(&pool).await,
        ("identity.revealed".to_owned(), id)
    );
    // set + reveal on top of save: three events and three audit entries.
    assert_eq!(event_audit_counts(&pool).await, (3, 3));
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM audit_entry WHERE audit_entry::text ~ 'SENTINEL|QQ 12')
              + (SELECT count(*) FROM event WHERE event::text ~ 'SENTINEL|QQ 12')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);

    // A ciphertext moved to another row is refused by the field binding.
    let other = employee(&pool, OWNER).await;
    sqlx::query("UPDATE people_employee SET id_number_enc=$1 WHERE id=$2")
        .bind(&sealed)
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<IdentityReveal>(
            &c,
            RevealInput {
                person: OWNER,
                field: Field::IdNumber
            }
        )
        .await
        .map(|r| r.value),
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn identity_needs_its_own_capability_and_scope_and_leaves_no_trace_when_refused(
    pool: PgPool,
) {
    fixture(&pool, "team").await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    run::<Save>(&c, input(MATE)).await.unwrap();
    run::<IdentitySet>(&c, identity(MATE)).await.unwrap();
    let before = event_audit_counts(&pool).await;
    let reveal = || RevealInput {
        person: MATE,
        field: Field::IdNumber,
    };

    // People editors without people.identity cannot set or reveal.
    revoke(&pool, MATE, "people.identity").await;
    let mc = ctx(&pool, &MATE_HASH);
    assert_eq!(
        run::<IdentityReveal>(&mc, reveal()).await.map(|r| r.value),
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<IdentitySet>(&mc, identity(MATE)).await,
        Err(ActionError::Denied)
    );
    // A holder outside the team, in another company, with nothing stored, or with bad input.
    let mut own = input(OWNER);
    own.manager = None;
    run::<Save>(&c, own).await.unwrap();
    let before = (before.0 + 1, before.1 + 1);
    assert_eq!(
        run::<IdentityReveal>(
            &c,
            RevealInput {
                person: OWNER,
                field: Field::NationalInsurance
            }
        )
        .await
        .map(|r| r.value),
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<IdentitySet>(&c, identity(OUTSIDER)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<IdentitySet>(&c, identity(FOREIGN)).await,
        Err(ActionError::NotFound)
    );
    let mut empty = identity(MATE);
    empty.id_number = None;
    empty.national_insurance = None;
    assert_eq!(
        run::<IdentitySet>(&c, empty).await,
        Err(ActionError::Invalid)
    );
    let mut ctl = identity(MATE);
    ctl.id_number = Some("12\n34".into());
    assert_eq!(run::<IdentitySet>(&c, ctl).await, Err(ActionError::Invalid));
    assert_eq!(event_audit_counts(&pool).await, before);
}
