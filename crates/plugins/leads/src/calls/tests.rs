use super::*;
use crate::testing::*;
use backbone_core::actions::{Action, AuthorityKind, Event, Scope, Validate, run};
use sqlx::PgPool;

#[derive(serde::Deserialize)]
struct Req(String, Value);
impl Validate for Req {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// A session action that makes the call the way the WhatsApp plugin will.
struct Probe;
impl Action for Probe {
    const NAME: &'static str = "whatsapp.call_probe";
    const CAPABILITY: &'static str = "leads.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Req;
    type Output = Value;
    async fn authorize(a: &Access, _: &Req, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        input: Req,
        tx: &mut Tx<'_>,
    ) -> Result<(Value, Vec<Event>), ActionError> {
        let out = calls::invoke("whatsapp", &input.0, access, tx, input.1).await?;
        Ok((out.value, vec![]))
    }
}

async fn setup(pool: &PgPool, scope: &str) {
    fixture(pool, scope).await;
    register().unwrap();
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'whatsapp',true)",
    )
    .bind(OWNER)
    .execute(pool)
    .await
    .unwrap();
    let pipeline = Uuid::from_u128(0xd1);
    let stage = Uuid::from_u128(0xd2);
    sqlx::query(
        "INSERT INTO leads_pipeline (id,created_by,company_id,name)
         VALUES ($1,$2,$3,'P')",
    )
    .bind(pipeline)
    .bind(OWNER)
    .bind(COMPANY)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO leads_stage (id,created_by,pipeline_id,name,kind,position)
         VALUES ($1,$2,$3,'New','open',1)",
    )
    .bind(stage)
    .bind(OWNER)
    .bind(pipeline)
    .execute(pool)
    .await
    .unwrap();
}

async fn put(pool: &PgPool, id: u128, owner: Uuid, phone: &str, merged_into: Option<u128>) {
    sqlx::query(
        "INSERT INTO leads_lead (id,created_by,company_id,pipeline_id,stage_id,owner_id,name,
            phone,phone_norm,status,next_follow_up_on,merged_into)
         VALUES ($1,$2,$3,$4,$5,$6,'Ann',$7,$7,
            CASE WHEN $8::uuid IS NULL THEN 'open' ELSE 'merged' END,
            CASE WHEN $8::uuid IS NULL THEN current_date END,$8)",
    )
    .bind(Uuid::from_u128(id))
    .bind(OWNER)
    .bind(COMPANY)
    .bind(Uuid::from_u128(0xd1))
    .bind(Uuid::from_u128(0xd2))
    .bind(owner)
    .bind(phone)
    .bind(merged_into.map(Uuid::from_u128))
    .execute(pool)
    .await
    .unwrap();
}

fn find(phone: &str) -> Req {
    Req("leads.lead_find_by_phone".into(), json!({ "phone": phone }))
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_number_finds_the_newest_unmerged_lead_however_it_is_written(pool: PgPool) {
    setup(&pool, "all").await;
    put(&pool, 0x1, OWNER, "447700900123", None).await;
    put(&pool, 0x2, OWNER, "447700900123", Some(0x1)).await;
    let c = ctx(&pool, &OWNER_HASH);
    for written in ["+44 7700 900123", "0044 (7700) 900-123", "447700900123"] {
        let out = run::<Probe>(&c, find(written)).await.unwrap();
        assert_eq!(out["lead"], json!(Uuid::from_u128(0x1)));
    }
    let none = run::<Probe>(&c, find("+44 7700 900999")).await.unwrap();
    assert!(none["lead"].is_null());
    assert!(matches!(
        run::<Probe>(&c, find("not a number")).await,
        Err(ActionError::Invalid)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lead_the_callers_scope_does_not_cover_is_not_found(pool: PgPool) {
    setup(&pool, "own").await;
    put(&pool, 0x1, OWNER, "447700900123", None).await;
    let seen = run::<Probe>(&ctx(&pool, &OWNER_HASH), find("447700900123"))
        .await
        .unwrap();
    assert_eq!(seen["lead"], json!(Uuid::from_u128(0x1)));
    let hidden = run::<Probe>(&ctx(&pool, &MATE_HASH), find("447700900123"))
        .await
        .unwrap();
    assert!(hidden["lead"].is_null());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn no_grant_and_another_caller_are_refused(pool: PgPool) {
    setup(&pool, "all").await;
    put(&pool, 0x1, OWNER, "447700900123", None).await;
    assert!(
        run::<Probe>(&ctx(&pool, &OUTSIDER_HASH), find("447700900123"))
            .await
            .is_err()
    );
    // Only the whatsapp plugin is on the list for this call.
    let other = Req(
        "leads.lead_find_by_phone".into(),
        json!({ "phone": "447700900123" }),
    );
    struct Other;
    impl Action for Other {
        const NAME: &'static str = "my_work.call_probe";
        const CAPABILITY: &'static str = "leads.view";
        const AUTHORITY: AuthorityKind = AuthorityKind::Session;
        const CHANGES_ACCESS: bool = false;
        type Input = Req;
        type Output = Value;
        async fn authorize(a: &Access, _: &Req, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
            Ok(a.scope)
        }
        async fn execute(
            access: &Access,
            input: Req,
            tx: &mut Tx<'_>,
        ) -> Result<(Value, Vec<Event>), ActionError> {
            let out = calls::invoke("my_work", &input.0, access, tx, input.1).await?;
            Ok((out.value, vec![]))
        }
    }
    assert!(run::<Other>(&ctx(&pool, &OWNER_HASH), other).await.is_err());
}

/// A session action that makes the follow-up call the way an automation rule will.
struct RuleProbe;
impl Action for RuleProbe {
    const NAME: &'static str = "automation.call_probe";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Req;
    type Output = Value;
    async fn authorize(a: &Access, _: &Req, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        input: Req,
        tx: &mut Tx<'_>,
    ) -> Result<(Value, Vec<Event>), ActionError> {
        let out = calls::invoke("automation", &input.0, access, tx, input.1).await?;
        let events = out
            .events
            .iter()
            .map(|e| Event {
                kind: e.kind,
                subject: e.subject,
            })
            .collect();
        Ok((out.value, events))
    }
}

fn set_follow_up(lead: u128, on: &str) -> Req {
    Req(
        "leads.followup_set_automated".into(),
        json!({ "lead": Uuid::from_u128(lead), "next_follow_up_on": on }),
    )
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_rule_moves_the_follow_up_of_an_open_lead_the_creator_covers(pool: PgPool) {
    setup(&pool, "own").await;
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'automation',true)",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    put(&pool, 0x1, OWNER, "447700900123", None).await;
    put(&pool, 0x2, MATE, "447700900124", None).await;
    put(&pool, 0x3, OWNER, "447700900125", Some(0x1)).await;
    let c = ctx(&pool, &OWNER_HASH);
    run::<RuleProbe>(&c, set_follow_up(0x1, "2999-01-01"))
        .await
        .unwrap();
    // The same date again is harmless.
    run::<RuleProbe>(&c, set_follow_up(0x1, "2999-01-01"))
        .await
        .unwrap();
    let on: String = sqlx::query_scalar(
        "SELECT to_char(next_follow_up_on,'YYYY-MM-DD') FROM leads_lead WHERE id=$1",
    )
    .bind(Uuid::from_u128(0x1))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(on, "2999-01-01");
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='followup.set' AND subject=$1")
            .bind(Uuid::from_u128(0x1))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(events, 2);
    // Another person's lead is out of scope, a merged lead is a record only, a past date and
    // an unknown lead are refused, and nothing changes.
    for (req, wanted) in [
        (set_follow_up(0x2, "2999-01-01"), ActionError::Denied),
        (set_follow_up(0x3, "2999-01-01"), ActionError::Conflict),
        (set_follow_up(0x1, "2000-01-01"), ActionError::Invalid),
        (set_follow_up(0x9, "2999-01-01"), ActionError::NotFound),
    ] {
        assert_eq!(run::<RuleProbe>(&c, req).await.err(), Some(wanted));
    }
    // Only the automation plugin is on the list, and the grant is the creator's own.
    assert!(
        run::<Probe>(&ctx(&pool, &OWNER_HASH), set_follow_up(0x1, "2999-01-01"))
            .await
            .is_err()
    );
    assert!(
        run::<RuleProbe>(
            &ctx(&pool, &OUTSIDER_HASH),
            set_follow_up(0x1, "2999-01-01")
        )
        .await
        .is_err()
    );
}

fn stage_of(lead: u128) -> Req {
    Req(
        "leads.lead_stage_kind".into(),
        json!({ "lead": Uuid::from_u128(lead) }),
    )
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_rule_reads_the_stage_kind_of_a_lead_the_creator_covers(pool: PgPool) {
    setup(&pool, "own").await;
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'automation',true)",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    put(&pool, 0x1, OWNER, "447700900123", None).await;
    put(&pool, 0x2, MATE, "447700900124", None).await;
    put(&pool, 0x3, OWNER, "447700900125", Some(0x1)).await;
    let c = ctx(&pool, &OWNER_HASH);
    let out = run::<RuleProbe>(&c, stage_of(0x1)).await.unwrap();
    assert_eq!(out["kind"], json!("open"));
    sqlx::query("UPDATE leads_stage SET kind='won'")
        .execute(&pool)
        .await
        .unwrap();
    let out = run::<RuleProbe>(&c, stage_of(0x1)).await.unwrap();
    assert_eq!(out["kind"], json!("won"));
    for (req, wanted) in [
        (stage_of(0x2), ActionError::Denied),
        (stage_of(0x3), ActionError::Conflict),
        (stage_of(0x9), ActionError::NotFound),
    ] {
        assert_eq!(run::<RuleProbe>(&c, req).await.err(), Some(wanted));
    }
    // Only automation may ask.
    assert!(run::<Probe>(&c, stage_of(0x1)).await.is_err());
}
