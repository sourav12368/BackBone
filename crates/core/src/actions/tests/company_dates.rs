use super::*;
use crate::actions::deliveries::{self, ClaimInput, FanOutInput};
use crate::dates;
use serde::Deserialize;
use serde_json::json;

const CO1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0101);
const CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0202);
const P1_OWN: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_1101);
const P1_TEAM: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_1102);
const P2_OWN: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2201);
const P2_TEAM: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2202);

const TOK1_OWN: [u8; 32] = [0x11; 32];
const TOK1_TEAM: [u8; 32] = [0x12; 32];
const TOK2_OWN: [u8; 32] = [0x21; 32];
const TOK2_TEAM: [u8; 32] = [0x22; 32];

async fn seed_two_companies(pool: &PgPool) {
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();

    for (company_id, actor_id, name, tz, week_start) in [
        (CO1, P1_OWN, "Azores Co", "Atlantic/Azores", 7_i16),
        (CO2, P2_OWN, "Nicosia Co", "Asia/Nicosia", 3_i16),
    ] {
        sqlx::query(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ($1,$2,$3,$4,'EUR',$5,'CY')",
        )
        .bind(company_id)
        .bind(actor_id)
        .bind(name)
        .bind(tz)
        .bind(week_start)
        .execute(pool)
        .await
        .unwrap();
    }

    for (person_id, company_id, email, token) in [
        (P1_OWN, CO1, "p1-own@example.invalid", &TOK1_OWN),
        (P1_TEAM, CO1, "p1-team@example.invalid", &TOK1_TEAM),
        (P2_OWN, CO2, "p2-own@example.invalid", &TOK2_OWN),
        (P2_TEAM, CO2, "p2-team@example.invalid", &TOK2_TEAM),
    ] {
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ($1,$2,$1,'Staff',$3,'active')",
        )
        .bind(person_id)
        .bind(company_id)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
        )
        .bind(person_id)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'my_work',true),
                (gen_random_uuid(),$1,'leads',true)",
    )
    .bind(P1_OWN)
    .execute(pool)
    .await
    .unwrap();

    for (person_id, scope) in [
        (P1_OWN, "own"),
        (P1_TEAM, "team"),
        (P2_OWN, "own"),
        (P2_TEAM, "team"),
    ] {
        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,'my_work.view',$2)",
        )
        .bind(person_id)
        .bind(scope)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn expected_company_date(pool: &PgPool, timezone: &str) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE $1)::date, 'YYYY-MM-DD')")
        .bind(timezone)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn read_dates(ctx: &Ctx<'_>, session_tz: Option<&str>) -> Result<CompanyDates, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    if let Some(tz) = session_tz {
        sqlx::query("SELECT set_config('TimeZone', $1, true)")
            .bind(tz)
            .execute(&mut *tx)
            .await?;
    }
    let access = authorize_read(ctx, "my_work", "my_work.view", &mut tx).await?;
    let dates = access.company_dates(&mut tx).await?;
    tx.commit().await?;
    Ok(dates)
}

#[derive(Deserialize)]
struct EmptyInput;

impl Validate for EmptyInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct EventWorkerProbe;

impl Action for EventWorkerProbe {
    const NAME: &'static str = "core.event_worker_dates_probe";
    const CAPABILITY: &'static str = "core";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = ();

    async fn authorize(_: &Access, _: &EmptyInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        access.company_dates(tx).await?;
        Ok(((), vec![]))
    }
}

struct ResetSystemProbe;

impl Action for ResetSystemProbe {
    const NAME: &'static str = "core.reset_system_dates_probe";
    const CAPABILITY: &'static str = "core";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = ();

    async fn authorize(_: &Access, _: &EmptyInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        access.company_dates(tx).await?;
        Ok(((), vec![]))
    }
}

struct ConsumerDatesProbe;

impl Action for ConsumerDatesProbe {
    const NAME: &'static str = "leads.consumer_dates_probe";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventConsumer;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = CompanyDates;

    async fn authorize(_: &Access, _: &EmptyInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<(CompanyDates, Vec<Event>), ActionError> {
        let dates = access.company_dates(tx).await?;
        Ok((dates, vec![]))
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn access_company_dates_resolves_two_companies_under_deployed_grants(pool: PgPool) {
    seed_two_companies(&pool).await;
    let app = super::as_app(&pool).await;

    let expected_co1 = expected_company_date(&pool, "Atlantic/Azores").await;
    let expected_co2 = expected_company_date(&pool, "Asia/Nicosia").await;
    assert!(dates::parse(&expected_co1).is_some());
    assert!(dates::parse(&expected_co2).is_some());

    // Personal (own) and manager (team) reads resolve their verified actor's company timezone
    // and week start under deployed `app` grants, even when the Postgres session timezone differs.
    for (token, expected_today, expected_week_start, session_tz) in [
        (&TOK1_OWN, &expected_co1, 7_u8, Some("Pacific/Kiritimati")),
        (&TOK1_TEAM, &expected_co1, 7_u8, Some("Pacific/Honolulu")),
        (&TOK2_OWN, &expected_co2, 3_u8, Some("Pacific/Kiritimati")),
        (&TOK2_TEAM, &expected_co2, 3_u8, Some("Pacific/Honolulu")),
    ] {
        let ctx = Ctx {
            pool: &app,
            session_hash: token,
        };
        let resolved = read_dates(&ctx, session_tz).await.unwrap();
        assert_eq!(
            resolved,
            CompanyDates {
                today: expected_today.clone(),
                week_start: expected_week_start,
            }
        );
    }

    // Also verifies verified EventConsumer authority derives company dates from its leased company.
    sqlx::query(
        "INSERT INTO event (id,created_by,kind,subject,payload)
         VALUES (gen_random_uuid(),$1,'whatsapp.message_received',$2,$3)",
    )
    .bind(P2_OWN)
    .bind(Uuid::now_v7())
    .bind(json!({}))
    .execute(&pool)
    .await
    .unwrap();
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: CO2,
            limit: None,
        },
    )
    .await
    .unwrap();
    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: CO2,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 1);
    let consumer_dates = run_consumer::<ConsumerDatesProbe>(&app, &claimed[0].lease(), EmptyInput)
        .await
        .unwrap();
    assert_eq!(
        consumer_dates,
        CompanyDates {
            today: expected_co2,
            week_start: 3,
        }
    );

    // Updating one company's settings only affects that company's next read.
    sqlx::query("UPDATE company SET timezone='Europe/Paris', week_start=1 WHERE id=$1")
        .bind(CO1)
        .execute(&pool)
        .await
        .unwrap();
    let updated_co1 = expected_company_date(&pool, "Europe/Paris").await;
    let ctx1 = Ctx {
        pool: &app,
        session_hash: &TOK1_OWN,
    };
    assert_eq!(
        read_dates(&ctx1, Some("Pacific/Kiritimati")).await.unwrap(),
        CompanyDates {
            today: updated_co1,
            week_start: 1,
        }
    );
    let ctx2 = Ctx {
        pool: &app,
        session_hash: &TOK2_TEAM,
    };
    assert_eq!(
        read_dates(&ctx2, Some("Pacific/Kiritimati")).await.unwrap(),
        CompanyDates {
            today: expected_company_date(&pool, "Asia/Nicosia").await,
            week_start: 3,
        }
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn access_company_dates_refuses_unavailable_authority_and_revoked_access(pool: PgPool) {
    seed_two_companies(&pool).await;
    let app = super::as_app(&pool).await;

    // System authorities without a person or company lease are refused with Denied.
    assert_eq!(
        dispatch::<EventWorkerProbe>(&app, Authority::EventWorker, EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<ResetSystemProbe>(&app, Authority::ResetSystem, EmptyInput).await,
        Err(ActionError::Denied)
    );

    // Direct calls on an Access with unavailable, inactive, or anonymized actors are refused.
    for bad_actor in [
        Uuid::nil(),
        Uuid::now_v7(),
        deliveries::EVENT_WORKER,
        reset::SYSTEM,
    ] {
        let mut tx = app.begin().await.unwrap();
        let bad_access = Access {
            actor: bad_actor,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        };
        assert_eq!(
            bad_access.company_dates(&mut tx).await,
            Err(ActionError::Denied)
        );
        tx.rollback().await.unwrap();
    }

    // Missing session or ungranted capability cannot obtain Access.
    let unknown_ctx = Ctx {
        pool: &app,
        session_hash: &[0x99; 32],
    };
    assert_eq!(
        read_dates(&unknown_ctx, None).await,
        Err(ActionError::Denied)
    );

    // An active session without the capability grant is also refused.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1")
        .bind(P1_TEAM)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read_dates(
            &Ctx {
                pool: &app,
                session_hash: &TOK1_TEAM,
            },
            None,
        )
        .await,
        Err(ActionError::Denied)
    );

    // Deactivated or anonymized actor is refused even if holding a bare Access inside a tx.
    let mut tx = app.begin().await.unwrap();
    let access_p1 = authorize_read(
        &Ctx {
            pool: &app,
            session_hash: &TOK1_OWN,
        },
        "my_work",
        "my_work.view",
        &mut tx,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(P1_OWN)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access_p1.company_dates(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    let mut tx = app.begin().await.unwrap();
    let access_p2 = authorize_read(
        &Ctx {
            pool: &app,
            session_hash: &TOK2_OWN,
        },
        "my_work",
        "my_work.view",
        &mut tx,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status='inactive', anonymized_at=now() WHERE id=$1")
        .bind(P2_OWN)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access_p2.company_dates(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    // Disabled plugin prevents authorize_read before Access is issued.
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read_dates(
            &Ctx {
                pool: &app,
                session_hash: &TOK2_TEAM,
            },
            None,
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
}
