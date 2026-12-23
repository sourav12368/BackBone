use super::*;
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use sqlx::PgPool;

use crate::testing::*;

const KEY_HEX: &str = "0707070707070707070707070707070707070707070707070707070707070707";

fn key() -> FieldKey {
    FieldKey::from_hex(KEY_HEX).unwrap()
}

fn sign(secret_hex: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&hex::decode(secret_hex).unwrap()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn pipeline(pool: &PgPool) -> Uuid {
    let stage = |n: &str, kind| StageInput {
        id: None,
        name: n.into(),
        kind,
    };
    run::<Save>(
        &ctx(pool, &OWNER_HASH),
        PipelineInput {
            id: None,
            name: "Weddings".into(),
            stages: vec![
                stage("New", StageKind::Open),
                stage("Booked", StageKind::Won),
                stage("Not now", StageKind::Lost),
            ],
        },
    )
    .await
    .unwrap()
}

/// A connected source of `kind`, pointed at a pipeline. Returns (source id, secret, pipeline).
async fn connected(pool: &PgPool, kind: &str) -> (Uuid, String, Uuid) {
    let pipeline = pipeline(pool).await;
    let (id, secret) = intake::connect(&ctx(pool, &OWNER_HASH), &key(), "leads", kind, "Website")
        .await
        .unwrap();
    run::<TargetSave>(
        &ctx(pool, &OWNER_HASH),
        TargetInput {
            intake_source: id,
            pipeline,
            lead_source: None,
        },
    )
    .await
    .unwrap();
    (id, secret.to_string(), pipeline)
}

fn form(delivery: &str, email: Option<&str>) -> Vec<u8> {
    json!({"delivery_id": delivery, "name": "Ann Example", "email": email, "phone": null})
        .to_string()
        .into_bytes()
}

async fn submit(
    pool: &PgPool,
    id: Uuid,
    secret: &str,
    body: &[u8],
) -> Result<IntakeReport, ActionError> {
    file_form(pool, &key(), id, body, &sign(secret, body)).await
}

async fn leads(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM leads_lead")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_signed_form_files_a_lead_due_today_and_a_repeat_changes_nothing(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, pipeline) = connected(&pool, "web_form").await;
    let body = form("sub-1", Some("ann@example.invalid"));
    let report = submit(&pool, id, &secret, &body).await.unwrap();
    assert_eq!(
        report,
        IntakeReport {
            filed: 1,
            repeated: 0,
            rejected: 0
        }
    );
    let row: (Uuid, String, Uuid, String) = sqlx::query_as(
        "SELECT pipeline_id, status, created_by, next_follow_up_on::text FROM leads_lead",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let today: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date,'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (pipeline, "open".into(), OWNER, today));
    // The person who connected the source is the audited actor, one entry per delivery.
    let audits: Vec<(Option<Uuid>,)> =
        sqlx::query_as("SELECT actor FROM audit_entry WHERE action='leads.intake'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(audits, [(Some(OWNER),)]);
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='lead.created'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(events, 1);
    // Redelivery is acknowledged and files nothing.
    let again = submit(&pool, id, &secret, &body).await.unwrap();
    assert_eq!(
        again,
        IntakeReport {
            filed: 0,
            repeated: 1,
            rejected: 0
        }
    );
    assert_eq!(leads(&pool).await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn leads_from_a_form_go_to_staff_in_turn(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "web_form").await;
    for n in 0..4 {
        let body = form(
            &format!("sub-{n}"),
            Some(&format!("lead{n}@example.invalid")),
        );
        submit(&pool, id, &secret, &body).await.unwrap();
    }
    let owners: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT owner_id,count(*) FROM leads_lead GROUP BY owner_id ORDER BY owner_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(owners, [(OWNER, 2), (MATE, 2)]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_narrow_connecting_person_keeps_the_leads_themselves(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "web_form").await;
    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability='leads.edit'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    for n in 0..2 {
        let body = form(&format!("s{n}"), Some(&format!("l{n}@example.invalid")));
        submit(&pool, id, &secret, &body).await.unwrap();
    }
    let owners: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT owner_id FROM leads_lead")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(owners, [OWNER]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn forged_tampered_wrong_source_and_revoked_requests_are_denied_without_writing(
    pool: PgPool,
) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "web_form").await;
    let (other_id, other_secret) = {
        let (i, s) = intake::connect(
            &ctx(&pool, &OWNER_HASH),
            &key(),
            "leads",
            "web_form",
            "Other",
        )
        .await
        .unwrap();
        (i, s.to_string())
    };
    let body = form("sub-1", Some("ann@example.invalid"));
    let good = sign(&secret, &body);
    let attempts = [
        // Signed with another source's secret, or with nothing, or garbage.
        file_form(&pool, &key(), id, &body, &sign(&other_secret, &body)).await,
        file_form(&pool, &key(), id, &body, "").await,
        file_form(&pool, &key(), id, &body, "sha256=zz").await,
        // A good signature over a different body.
        file_form(
            &pool,
            &key(),
            id,
            &form("sub-2", Some("x@example.invalid")),
            &good,
        )
        .await,
        // A good signature presented to another source id, and to an unknown one.
        file_form(&pool, &key(), other_id, &body, &good).await,
        file_form(&pool, &key(), Uuid::from_u128(0x77), &body, &good).await,
        // The right secret under the wrong field key.
        file_form(
            &pool,
            &FieldKey::from_hex(&"09".repeat(32)).unwrap(),
            id,
            &body,
            &good,
        )
        .await,
    ];
    for attempt in attempts {
        assert_eq!(attempt, Err(ActionError::Denied));
    }
    run::<intake::Revoke>(&ctx(&pool, &OWNER_HASH), intake::RevokeInput { id })
        .await
        .unwrap();
    assert_eq!(
        file_form(&pool, &key(), id, &body, &good).await,
        Err(ActionError::Denied)
    );
    assert_eq!(leads(&pool).await, 0);
    let claimed: i64 = sqlx::query_scalar("SELECT count(*) FROM intake_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(claimed, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_secret_is_not_in_the_database_and_a_form_cannot_use_a_meta_source(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "meta_lead_ads").await;
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_sealed FROM intake_source WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let raw = hex::decode(&secret).unwrap();
    assert!(!sealed.windows(raw.len()).any(|w| w == raw.as_slice()));
    let body = form("sub-1", Some("ann@example.invalid"));
    assert_eq!(
        submit(&pool, id, &secret, &body).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_bad_payload_is_refused_and_can_be_resent_with_the_same_delivery_id(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "web_form").await;
    let unreachable = form("sub-1", None);
    assert_eq!(
        submit(&pool, id, &secret, &unreachable).await,
        Err(ActionError::Invalid)
    );
    let not_json = b"not json";
    assert_eq!(
        submit(&pool, id, &secret, not_json).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(leads(&pool).await, 0);
    let fixed = form("sub-1", Some("ann@example.invalid"));
    assert_eq!(submit(&pool, id, &secret, &fixed).await.unwrap().filed, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_source_without_a_target_a_lost_grant_or_a_disabled_plugin_files_nothing(pool: PgPool) {
    fixture(&pool, "all").await;
    let (no_target, no_target_secret) = intake::connect(
        &ctx(&pool, &OWNER_HASH),
        &key(),
        "leads",
        "web_form",
        "Loose",
    )
    .await
    .unwrap();
    let body = form("sub-1", Some("ann@example.invalid"));
    assert_eq!(
        submit(&pool, no_target, &no_target_secret, &body).await,
        Err(ActionError::NotFound)
    );
    let (id, secret, _) = connected(&pool, "web_form").await;
    sqlx::query(
        "UPDATE person_grant SET scope='off' WHERE person_id=$1 AND capability='leads.edit'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        submit(&pool, id, &secret, &body).await,
        Err(ActionError::Denied)
    );
    sqlx::query(
        "UPDATE person_grant SET scope='all' WHERE person_id=$1 AND capability='leads.edit'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        submit(&pool, id, &secret, &body).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(leads(&pool).await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn connecting_needs_admin_settings_company_wide_and_a_new_name(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    intake::connect(&c, &key(), "leads", "web_form", "Website")
        .await
        .unwrap();
    assert_eq!(
        intake::connect(&c, &key(), "leads", "web_form", "WEBSITE")
            .await
            .map(|_| ()),
        Err(ActionError::Conflict)
    );
    assert_eq!(
        intake::connect(&c, &key(), "payroll", "web_form", "Odd")
            .await
            .map(|_| ()),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        intake::connect(&c, &key(), "leads", "carrier_pigeon", "Odd")
            .await
            .map(|_| ()),
        Err(ActionError::Invalid)
    );
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability='admin.settings'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        intake::connect(&c, &key(), "leads", "web_form", "Second")
            .await
            .map(|_| ()),
        Err(ActionError::Denied)
    );
    let sources: i64 = sqlx::query_scalar("SELECT count(*) FROM intake_source")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sources, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_target_must_be_in_the_same_company_and_a_live_leads_source(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, _, pipeline) = connected(&pool, "web_form").await;
    foreign_company(&pool).await;
    sqlx::query("UPDATE leads_pipeline SET company_id='00000000-0000-0000-0000-0000000000a2'")
        .execute(&pool)
        .await
        .unwrap();
    let moved = run::<TargetSave>(
        &ctx(&pool, &OWNER_HASH),
        TargetInput {
            intake_source: id,
            pipeline,
            lead_source: None,
        },
    )
    .await;
    assert_eq!(moved, Err(ActionError::NotFound));
    let unknown = run::<TargetSave>(
        &ctx(&pool, &OWNER_HASH),
        TargetInput {
            intake_source: Uuid::from_u128(0x55),
            pipeline,
            lead_source: None,
        },
    )
    .await;
    assert_eq!(unknown, Err(ActionError::NotFound));
}

fn graph(email: Option<&str>, name: &str) -> Value {
    let mut fields = vec![json!({"name": "full_name", "values": [name]})];
    if let Some(email) = email {
        fields.push(json!({"name": "email", "values": [email]}));
    }
    json!({"id": "x", "field_data": fields})
}

fn webhook(ids: &[&str]) -> Vec<u8> {
    let changes: Vec<Value> = ids
        .iter()
        .map(|id| json!({"field": "leadgen", "value": {"leadgen_id": id, "form_id": "f"}}))
        .collect();
    json!({"object": "page", "entry": [{"id": "page", "changes": changes}]})
        .to_string()
        .into_bytes()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_meta_test_lead_is_fetched_by_id_and_filed_once(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "meta_lead_ads").await;
    let fixtures = std::collections::HashMap::from([
        ("111", graph(Some("meta@example.invalid"), "Meta Person")),
        ("222", graph(None, "No Contact")),
    ]);
    let fetch = async |lead_id: String| fixtures.get(lead_id.as_str()).cloned();
    let body = webhook(&["111", "222"]);
    let sig = sign(&secret, &body);
    let report = file_meta(&pool, &key(), id, &body, &sig, fetch)
        .await
        .unwrap();
    assert_eq!(
        report,
        IntakeReport {
            filed: 1,
            repeated: 0,
            rejected: 1
        }
    );
    let row: (String, String) = sqlx::query_as("SELECT name, email_norm FROM leads_lead")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row, ("Meta Person".into(), "meta@example.invalid".into()));
    // Meta retries: the filed lead is a repeat and the rejected one is rejected again.
    let again = file_meta(&pool, &key(), id, &body, &sig, fetch)
        .await
        .unwrap();
    assert_eq!(
        again,
        IntakeReport {
            filed: 0,
            repeated: 1,
            rejected: 1
        }
    );
    assert_eq!(leads(&pool).await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn meta_deliveries_are_verified_and_an_unfetchable_lead_is_retried(pool: PgPool) {
    fixture(&pool, "all").await;
    let (id, secret, _) = connected(&pool, "meta_lead_ads").await;
    let body = webhook(&["333"]);
    let nothing = async |_: String| None::<Value>;
    let forged = file_meta(
        &pool,
        &key(),
        id,
        &body,
        &sign("00".repeat(32).as_str(), &body),
        nothing,
    )
    .await;
    assert_eq!(forged, Err(ActionError::Denied));
    let unreachable = file_meta(&pool, &key(), id, &body, &sign(&secret, &body), nothing).await;
    assert_eq!(unreachable, Err(ActionError::Storage));
    assert_eq!(leads(&pool).await, 0);
    // The webhook body is never trusted for the lead's details: only the id is read.
    let lying = json!({"entry": [{"changes": [{"field": "leadgen",
        "value": {"leadgen_id": "444", "name": "Injected", "email": "evil@example.invalid"}}]}]})
    .to_string()
    .into_bytes();
    let fetch = async |_: String| Some(graph(Some("real@example.invalid"), "Real Person"));
    file_meta(&pool, &key(), id, &lying, &sign(&secret, &lying), fetch)
        .await
        .unwrap();
    let email: String = sqlx::query_scalar("SELECT email_norm FROM leads_lead")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(email, "real@example.invalid");
}
