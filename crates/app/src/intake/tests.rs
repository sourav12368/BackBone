use super::*;
use axum::{body::Body, http::Request};
use backbone_core::actions::{Ctx, intake, run};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tower::ServiceExt;

const KEY_HEX: &str = "0707070707070707070707070707070707070707070707070707070707070707";
static HASH: [u8; 32] = [0x11; 32];

async fn seed(pool: &PgPool) -> (Uuid, String) {
    backbone_plugin_leads::migrate(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status)
        VALUES ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1',
                '00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat('11',32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','leads',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        SELECT gen_random_uuid(),id,id,c,'all' FROM person, unnest(ARRAY['leads.edit','leads.view','admin.settings']) AS c;
        INSERT INTO leads_pipeline (id,created_by,company_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','Weddings');
        INSERT INTO leads_stage (id,created_by,pipeline_id,name,position,kind)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','New',1,'open');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    let ctx = Ctx {
        pool,
        session_hash: &HASH,
    };
    let key = intake::FieldKey::from_hex(KEY_HEX).unwrap();
    let (id, secret) = intake::connect(&ctx, &key, "leads", "web_form", "Website")
        .await
        .unwrap();
    run::<backbone_plugin_leads::intake::TargetSave>(
        &ctx,
        backbone_plugin_leads::intake::TargetInput {
            intake_source: id,
            pipeline: Uuid::from_u128(0xb1),
            lead_source: None,
        },
    )
    .await
    .unwrap();
    (id, secret.to_string())
}

fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&hex::decode(secret).unwrap()).unwrap();
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

async fn post_form(app: Router, id: Uuid, body: Vec<u8>, signature: Option<String>) -> StatusCode {
    let mut request = Request::post(format!("/intake/leads/{id}/form"));
    if let Some(signature) = signature {
        request = request.header("x-signature-256", signature);
    }
    app.oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
        .status()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_signed_post_files_a_lead_and_everything_else_is_refused(pool: PgPool) {
    let (id, secret) = seed(&pool).await;
    let app = routes(pool.clone(), intake::FieldKey::from_hex(KEY_HEX).unwrap());
    let body = serde_json::json!({"delivery_id": "s1", "name": "Ann Example", "email": "ann@example.invalid"})
        .to_string()
        .into_bytes();
    let good = sign(&secret, &body);
    assert_eq!(
        post_form(app.clone(), id, body.clone(), None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_form(app.clone(), id, body.clone(), Some("sha256=00".into())).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_form(app.clone(), id, body.clone(), Some(good.clone())).await,
        StatusCode::OK
    );
    // A repeat is acknowledged without filing again.
    assert_eq!(
        post_form(app.clone(), id, body.clone(), Some(good.clone())).await,
        StatusCode::OK
    );
    let leads: i64 = sqlx::query_scalar("SELECT count(*) FROM leads_lead")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(leads, 1);
    let unreachable = serde_json::json!({"delivery_id": "s2", "name": "No Contact"})
        .to_string()
        .into_bytes();
    let sig = sign(&secret, &unreachable);
    assert_eq!(
        post_form(app.clone(), id, unreachable, Some(sig)).await,
        StatusCode::BAD_REQUEST
    );
    let huge = vec![b'x'; BODY_MAX + 1];
    let sig = sign(&secret, &huge);
    assert_eq!(
        post_form(app, id, huge, Some(sig)).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_flood_is_stopped_before_the_database_and_other_sources_are_not_blocked(pool: PgPool) {
    let (id, _secret) = seed(&pool).await;
    // Three requests a minute for one source, whatever they are.
    let app = routes_limited(
        pool.clone(),
        intake::FieldKey::from_hex(KEY_HEX).unwrap(),
        3,
        100,
    );
    for _ in 0..3 {
        assert_eq!(
            post_form(app.clone(), id, b"{}".to_vec(), None).await,
            StatusCode::UNAUTHORIZED
        );
    }
    // With the pool closed, the next one can only be answered by the limiter.
    pool.close().await;
    assert_eq!(
        post_form(app.clone(), id, b"{}".to_vec(), None).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Another source has its own count, so the limiter lets it through.
    assert_eq!(
        post_form(app, Uuid::from_u128(9), b"{}".to_vec(), None).await,
        StatusCode::UNAUTHORIZED
    );
}

#[test]
fn the_whole_endpoint_has_a_limit_too() {
    let limiter = Limiter::new(10, 2);
    assert!(limiter.allow(Uuid::from_u128(1)));
    assert!(limiter.allow(Uuid::from_u128(2)));
    assert!(!limiter.allow(Uuid::from_u128(3)));
}
