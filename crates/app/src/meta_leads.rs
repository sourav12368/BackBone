//! Meta lead ads (decision 0043): the address check Meta makes when a page is subscribed, and
//! the signed delivery that names each new lead. The delivery carries only a lead id; the
//! lead itself is read from Meta's Graph API with the page access token.
//!
//! The page access token and the verify token are deployment settings, so these routes are
//! not mounted until both are set. A route that always failed would make Meta retry forever.
use crate::graph::{DEFAULT_BASE, GraphClient};
use crate::intake::{ALL_SOURCES_PER_MINUTE, Limiter, PER_SOURCE_PER_MINUTE, status};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use backbone_core::actions::intake::FieldKey;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

const BODY_MAX: usize = 256 * 1024;
/// Meta's challenge is a number; anything longer or odder is not echoed back.
const CHALLENGE_MAX: usize = 64;

#[derive(Clone)]
struct MetaState {
    pool: PgPool,
    key: Arc<FieldKey>,
    graph: Arc<GraphClient>,
    verify_token: Arc<Zeroizing<String>>,
    limiter: Arc<Limiter>,
}

/// The routes, if `META_PAGE_TOKEN` and `META_VERIFY_TOKEN` are both set. `META_GRAPH_BASE`
/// may point at another address (a stand-in for Meta); it defaults to Meta's own.
pub fn routes_from_env(pool: PgPool, key: FieldKey) -> Result<Option<Router>, std::io::Error> {
    let page = std::env::var("META_PAGE_TOKEN").unwrap_or_default();
    let verify = std::env::var("META_VERIFY_TOKEN").unwrap_or_default();
    if page.trim().is_empty() || verify.trim().is_empty() {
        return Ok(None);
    }
    let base = std::env::var("META_GRAPH_BASE").unwrap_or_else(|_| DEFAULT_BASE.to_owned());
    let graph = GraphClient::new(&base, &page).map_err(|_| std::io::Error::other("meta.config"))?;
    Ok(Some(routes(pool, key, graph, &verify)))
}

pub fn routes(pool: PgPool, key: FieldKey, graph: GraphClient, verify_token: &str) -> Router {
    Router::new()
        .route("/intake/meta/{source}", get(check).post(receive))
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .with_state(MetaState {
            pool,
            key: Arc::new(key),
            graph: Arc::new(graph),
            verify_token: Arc::new(Zeroizing::new(verify_token.trim().to_owned())),
            limiter: Arc::new(Limiter::new(PER_SOURCE_PER_MINUTE, ALL_SOURCES_PER_MINUTE)),
        })
}

/// Meta's address check: `hub.mode=subscribe`, our verify token, and a challenge to echo.
async fn check(
    State(state): State<MetaState>,
    Path(source): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if !state.limiter.allow(source) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let get = |name: &str| query.get(name).map_or("", String::as_str);
    let token_ok = bool::from(
        get("hub.verify_token")
            .as_bytes()
            .ct_eq(state.verify_token.as_bytes()),
    );
    let challenge = get("hub.challenge");
    let challenge_ok = (1..=CHALLENGE_MAX).contains(&challenge.len())
        && challenge.bytes().all(|b| b.is_ascii_alphanumeric());
    if !token_ok || get("hub.mode") != "subscribe" || !challenge_ok {
        return StatusCode::FORBIDDEN.into_response();
    }
    let live = sqlx::query_scalar!(
        "SELECT 1 AS \"one!\" FROM intake_source
         WHERE id=$1 AND kind='meta_lead_ads' AND revoked_at IS NULL",
        source
    )
    .fetch_optional(&state.pool)
    .await;
    match live {
        Ok(Some(_)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            challenge.to_owned(),
        )
            .into_response(),
        Ok(None) => StatusCode::FORBIDDEN.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// A delivery signed with the Meta app secret. Each lead it names is read from Graph and
/// filed once; a lead Meta cannot give us makes the whole delivery fail so Meta retries.
async fn receive(
    State(state): State<MetaState>,
    Path(source): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    if !state.limiter.allow(source) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let delivery = match backbone_plugin_leads::intake::read_meta_delivery(
        &state.pool,
        &state.key,
        source,
        &body,
        signature,
    )
    .await
    {
        Ok(delivery) => delivery,
        Err(error) => return status(&error).into_response(),
    };
    let mut report = backbone_plugin_leads::intake::IntakeReport::default();
    for id in delivery.lead_ids.clone() {
        // A lead Meta cannot give us fails the whole delivery, so Meta sends it again.
        let Ok(raw) = state.graph.get(&id, &[("fields", "field_data")]).await else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if let Err(error) = backbone_plugin_leads::intake::file_meta_lead(
            &state.pool,
            &delivery,
            id,
            &raw,
            &mut report,
        )
        .await
        {
            return status(&error).into_response();
        }
    }
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({
            "filed": report.filed,
            "repeated": report.repeated,
            "rejected": report.rejected,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
