//! The milestone's first promise end to end: a Meta test lead reaches its owner's My Work
//! straight away (well inside a minute), stays out of everyone else's, and follows the lead
//! when it is handed to someone else.
use crate::plugins::migrate_all;
use backbone::my_work::screen::screen;
use backbone_core::actions::{Ctx, intake, run};
use backbone_core::screens::{Block, Cell};
use backbone_plugin_leads::reassign::{Reassign, ReassignInput};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

const OWNER: Uuid = Uuid::from_u128(0x11);
static OWNER_HASH: [u8; 32] = [0x11; 32];
static MATE_HASH: [u8; 32] = [0x12; 32];
static PEER_HASH: [u8; 32] = [0x13; 32];
const KEY_HEX: &str = "0707070707070707070707070707070707070707070707070707070707070707";

fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

async fn setup(pool: &PgPool) {
    migrate_all(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000013','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Peer','p@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','leads',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        SELECT gen_random_uuid(),id,id,c,'own' FROM person, unnest(ARRAY['my_work.view','projects.view','leads.view']) AS c;
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','admin.settings','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','leads.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000012','leads.edit','own');
        INSERT INTO leads_pipeline (id,created_by,company_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','Weddings');
        INSERT INTO leads_stage (id,created_by,pipeline_id,name,position,kind)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','New',1,'open');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// The lead names shown in the Lead follow-ups table of a person's My Work screen.
async fn leads_shown(pool: &PgPool, hash: &'static [u8; 32]) -> Vec<String> {
    let screen = screen(&ctx(pool, hash), "").await.unwrap();
    let mut blocks = screen.blocks.into_iter();
    while let Some(block) = blocks.next() {
        if matches!(block, Block::Heading("my-work-leads"))
            && let Some(Block::Table { rows, .. }) = blocks.next()
        {
            return rows
                .into_iter()
                .filter_map(|mut row| match row.remove(0) {
                    Cell::Text(name)
                    | Cell::Link { text: name, .. }
                    | Cell::LinkTo { text: name, .. } => Some(name),
                    Cell::Label(_) => None,
                })
                .collect();
        }
    }
    Vec::new()
}

#[sqlx::test(migrations = false)]
async fn a_meta_lead_reaches_its_owners_my_work_and_follows_a_reassignment(pool: PgPool) {
    setup(&pool).await;
    let key = intake::FieldKey::from_hex(KEY_HEX).unwrap();
    let (source, secret) = intake::connect(
        &ctx(&pool, &OWNER_HASH),
        &key,
        "leads",
        "meta_lead_ads",
        "Meta",
    )
    .await
    .unwrap();
    run::<backbone_plugin_leads::intake::TargetSave>(
        &ctx(&pool, &OWNER_HASH),
        backbone_plugin_leads::intake::TargetInput {
            intake_source: source,
            pipeline: Uuid::from_u128(0xb1),
            lead_source: None,
        },
    )
    .await
    .unwrap();
    let body = br#"{"entry":[{"changes":[{"field":"leadgen","value":{"leadgen_id":"L1"}}]}]}"#;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&hex::decode(&*secret).unwrap()).unwrap();
    mac.update(body);
    let signature = hex::encode(mac.finalize().into_bytes());
    let report = backbone_plugin_leads::intake::file_meta(
        &pool,
        &key,
        source,
        body,
        &signature,
        async |_id: String| {
            Some(serde_json::json!({"field_data": [
                {"name": "full_name", "values": ["Ann Example"]},
                {"name": "email", "values": ["ann@example.invalid"]}]}))
        },
    )
    .await
    .unwrap();
    assert_eq!(report.filed, 1);

    // The new lead is in its owner's My Work at once, and in nobody else's.
    let lead: Uuid = sqlx::query_scalar("SELECT id FROM leads_lead")
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM leads_lead WHERE id=$1")
        .bind(lead)
        .fetch_one(&pool)
        .await
        .unwrap();
    let (first, second, other) = if owner == OWNER {
        (&OWNER_HASH, &MATE_HASH, Uuid::from_u128(0x12))
    } else {
        (&MATE_HASH, &OWNER_HASH, OWNER)
    };
    assert_eq!(leads_shown(&pool, first).await, ["Ann Example"]);
    assert!(leads_shown(&pool, second).await.is_empty());
    assert!(leads_shown(&pool, &PEER_HASH).await.is_empty());

    // Handed to someone else, it leaves the first list and appears in the second.
    run::<Reassign>(
        &ctx(&pool, &OWNER_HASH),
        ReassignInput { lead, owner: other },
    )
    .await
    .unwrap();
    assert!(leads_shown(&pool, first).await.is_empty());
    assert_eq!(leads_shown(&pool, second).await, ["Ann Example"]);

    // With Projects switched off there are no tasks, but the page and its leads stay.
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(leads_shown(&pool, second).await, ["Ann Example"]);
}
