use super::*;
use axum::{body::Body, http::Request};
use backbone_core::actions::{Ctx, intake, run};
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use tower::ServiceExt;

const KEY_HEX: &str = "0707070707070707070707070707070707070707070707070707070707070707";
const APP_SECRET: &str = "0123456789abcdef0123456789abcdef";
const VERIFY: &str = "verify-me";
static HASH: [u8; 32] = [0x11; 32];

async fn seed(pool: &PgPool) -> Uuid {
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
    let id = intake::connect_given(&ctx, &key, "leads", "meta_lead_ads", "Ads", APP_SECRET)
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
    id
}

/// A stand-in for Meta's Graph API that knows two leads.
async fn graph_stand_in() -> GraphClient {
    let app = Router::new().route(
        "/v1/{id}",
        get(|Path(id): Path<String>| async move {
            let body = match id.as_str() {
                "111" => json!({"field_data": [
                    {"name": "full_name", "values": ["Meta Person"]},
                    {"name": "email", "values": ["meta@example.invalid"]}]}),
                _ => return (StatusCode::NOT_FOUND, String::new()),
            };
            (StatusCode::OK, body.to_string())
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    GraphClient::new(&format!("http://127.0.0.1:{port}/v1"), "page-token").unwrap()
}

fn sign(body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(APP_SECRET.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn webhook(ids: &[&str]) -> Vec<u8> {
    let changes: Vec<_> = ids
        .iter()
        .map(|id| json!({"field": "leadgen", "value": {"leadgen_id": id}}))
        .collect();
    json!({"object": "page", "entry": [{"changes": changes}]})
        .to_string()
        .into_bytes()
}

async fn app(pool: &PgPool) -> Router {
    routes(
        pool.clone(),
        intake::FieldKey::from_hex(KEY_HEX).unwrap(),
        graph_stand_in().await,
        VERIFY,
    )
}

async fn get_check(app: Router, id: Uuid, query: &str) -> (StatusCode, String) {
    let response = app
        .oneshot(
            Request::get(format!("/intake/meta/{id}?{query}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn post_hook(app: Router, id: Uuid, body: Vec<u8>, signature: Option<String>) -> StatusCode {
    let mut request = Request::post(format!("/intake/meta/{id}"));
    if let Some(signature) = signature {
        request = request.header("x-hub-signature-256", signature);
    }
    app.oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
        .status()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_address_check_echoes_the_challenge_only_for_the_right_token_and_a_live_source(
    pool: PgPool,
) {
    let id = seed(&pool).await;
    let app = app(&pool).await;
    let good = "hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=1158201444";
    assert_eq!(
        get_check(app.clone(), id, good).await,
        (StatusCode::OK, "1158201444".to_owned())
    );
    for bad in [
        "hub.mode=subscribe&hub.verify_token=nope&hub.challenge=1",
        "hub.mode=unsubscribe&hub.verify_token=verify-me&hub.challenge=1",
        "hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=%3Cscript%3E",
        "hub.mode=subscribe&hub.verify_token=verify-me",
    ] {
        assert_eq!(
            get_check(app.clone(), id, bad).await.0,
            StatusCode::FORBIDDEN,
            "{bad}"
        );
    }
    // An id that is not a Meta source gets nothing, even with the right token.
    assert_eq!(
        get_check(app, Uuid::from_u128(9), good).await.0,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_signed_delivery_files_the_lead_read_from_graph_and_unsigned_ones_are_refused(
    pool: PgPool,
) {
    let id = seed(&pool).await;
    let app = app(&pool).await;
    let body = webhook(&["111"]);
    assert_eq!(
        post_hook(app.clone(), id, body.clone(), None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_hook(app.clone(), id, body.clone(), Some(sign(b"other"))).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_hook(app.clone(), id, body.clone(), Some(sign(&body))).await,
        StatusCode::OK
    );
    // Meta repeats deliveries; the lead is filed once.
    assert_eq!(
        post_hook(app.clone(), id, body.clone(), Some(sign(&body))).await,
        StatusCode::OK
    );
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM leads_lead")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(names, vec!["Meta Person".to_owned()]);
    // A lead Meta cannot give us fails the delivery so Meta tries again.
    let missing = webhook(&["999"]);
    assert_eq!(
        post_hook(app, id, missing.clone(), Some(sign(&missing))).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_routes_stay_off_until_both_tokens_are_set(pool: PgPool) {
    // The tokens are read from the environment, which the other tests do not touch.
    for var in ["META_PAGE_TOKEN", "META_VERIFY_TOKEN"] {
        assert!(
            std::env::var(var).is_err(),
            "{var} must not be set in tests"
        );
    }
    let key = intake::FieldKey::from_hex(KEY_HEX).unwrap();
    assert!(routes_from_env(pool, key).unwrap().is_none());
}
