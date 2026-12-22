//! WhatsApp and Leads together: a message from a number that belongs to a lead lands on that
//! lead's conversation, through Leads' own call and under the connecting person's scope.
use crate::plugins::{migrate_all, register_calls};
use backbone_core::actions::{Ctx, intake};
use backbone_plugin_whatsapp::{inbound, settings};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

const OWNER: Uuid = Uuid::from_u128(0x11);
static OWNER_HASH: [u8; 32] = [0x11; 32];
const KEY_HEX: &str = "0707070707070707070707070707070707070707070707070707070707070707";
const APP_SECRET: &str = "meta-app-secret";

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
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','whatsapp',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','leads',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        SELECT gen_random_uuid(),id,id,c,'own' FROM person, unnest(ARRAY['my_work.view','projects.view','leads.view']) AS c;
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','admin.settings','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','leads.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','whatsapp.view','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','whatsapp.send','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','whatsapp.manage','all'),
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

fn sign(body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(APP_SECRET.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn inbound_body(from: &str, id: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"entry":[{"changes":[{"value":{
        "metadata":{"phone_number_id":"109876543210"},
        "contacts":[{"wa_id": from, "profile":{"name":"Ann Example"}}],
        "messages":[{"from": from, "id": id, "type":"text","text":{"body":"Is the quote still open?"}}]
    }}]}]}))
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn an_inbound_whatsapp_message_is_linked_to_the_lead_with_that_number(pool: PgPool) {
    setup(&pool).await;
    register_calls().unwrap();
    let key = intake::FieldKey::from_hex(KEY_HEX).unwrap();
    // A lead with this number arrives through a Meta lead ad.
    let (lead_source, secret) = intake::connect(
        &ctx(&pool, &OWNER_HASH),
        &key,
        "leads",
        "meta_lead_ads",
        "Meta",
    )
    .await
    .unwrap();
    backbone_core::actions::run::<backbone_plugin_leads::intake::TargetSave>(
        &ctx(&pool, &OWNER_HASH),
        backbone_plugin_leads::intake::TargetInput {
            intake_source: lead_source,
            pipeline: Uuid::from_u128(0xb1),
            lead_source: None,
        },
    )
    .await
    .unwrap();
    let ad = br#"{"entry":[{"changes":[{"field":"leadgen","value":{"leadgen_id":"L1"}}]}]}"#;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&hex::decode(&*secret).unwrap()).unwrap();
    mac.update(ad);
    backbone_plugin_leads::intake::file_meta(
        &pool,
        &key,
        lead_source,
        ad,
        &hex::encode(mac.finalize().into_bytes()),
        async |_id: &str| {
            Some(serde_json::json!({"field_data": [
                {"name": "full_name", "values": ["Ann Example"]},
                {"name": "phone_number", "values": ["+44 7700 900123"]}]}))
        },
    )
    .await
    .unwrap();
    let lead: Uuid = sqlx::query_scalar("SELECT id FROM leads_lead")
        .fetch_one(&pool)
        .await
        .unwrap();

    // WhatsApp is connected and a message arrives from the same number.
    let source = settings::connect_webhook(&ctx(&pool, &OWNER_HASH), &key, "WhatsApp", APP_SECRET)
        .await
        .unwrap();
    settings::save(
        &ctx(&pool, &OWNER_HASH),
        &key,
        Uuid::from_u128(0xa1),
        settings::SaveInput {
            phone_number_id: "109876543210".into(),
            business_account_id: "200000000001".into(),
            token_sealed: None,
            verify_token_hash: None,
            intake_source: Some(source),
            mode: "stand_in".into(),
        },
        None,
        None,
    )
    .await
    .unwrap();
    let body = inbound_body("447700900123", "wamid.1");
    let report = inbound::receive(&pool, &key, source, &body, &sign(&body))
        .await
        .unwrap();
    assert_eq!(report.messages, 1);
    let linked: Option<Uuid> = sqlx::query_scalar("SELECT lead_id FROM whatsapp_contact")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(linked, Some(lead));

    // A number no lead has stays unlinked.
    let other = inbound_body("447700900999", "wamid.2");
    inbound::receive(&pool, &key, source, &other, &sign(&other))
        .await
        .unwrap();
    let unlinked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM whatsapp_contact WHERE lead_id IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unlinked, 1);
}
