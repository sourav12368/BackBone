//! Public intake routes. A request is trusted only because its body carries a valid HMAC
//! signature from a connected source (decision 0043); there is no cookie and no session.
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use backbone_core::actions::{ActionError, intake::FieldKey};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Largest request body accepted. A form submission is a few hundred bytes.
const BODY_MAX: usize = 64 * 1024;

/// Requests allowed in one minute for any one source, and for the whole endpoint. These are
/// counted before anything is read from the database, so a flood of unsigned requests costs
/// the database nothing past the limit.
pub(crate) const PER_SOURCE_PER_MINUTE: u32 = 120;
pub(crate) const ALL_SOURCES_PER_MINUTE: u32 = 1200;
const WINDOW: Duration = Duration::from_secs(60);
/// The table of sources seen is cleared of idle ones when it grows past this.
const TABLE_MAX: usize = 10_000;

/// Sources seen in the current window, and the endpoint-wide count.
type Seen = (HashMap<Uuid, (Instant, u32)>, (Instant, u32));

/// A fixed-window counter per key, in memory. A restart forgets it, which only ever lets a
/// few extra requests through.
pub(crate) struct Limiter {
    per_source: u32,
    all: u32,
    seen: Mutex<Seen>,
}

impl Limiter {
    pub(crate) fn new(per_source: u32, all: u32) -> Self {
        Self {
            per_source,
            all,
            seen: Mutex::new((HashMap::new(), (Instant::now(), 0))),
        }
    }

    pub(crate) fn allow(&self, source: Uuid) -> bool {
        let now = Instant::now();
        let Ok(mut guard) = self.seen.lock() else {
            return false;
        };
        let (sources, all) = &mut *guard;
        if now.duration_since(all.0) >= WINDOW {
            *all = (now, 0);
        }
        if all.1 >= self.all {
            return false;
        }
        if sources.len() >= TABLE_MAX {
            sources.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        }
        let entry = sources.entry(source).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= self.per_source {
            return false;
        }
        entry.1 += 1;
        all.1 += 1;
        true
    }
}

#[derive(Clone)]
struct State_ {
    pool: PgPool,
    key: Arc<FieldKey>,
    limiter: Arc<Limiter>,
}

pub fn routes(pool: PgPool, key: FieldKey) -> Router {
    routes_limited(pool, key, PER_SOURCE_PER_MINUTE, ALL_SOURCES_PER_MINUTE)
}

fn routes_limited(pool: PgPool, key: FieldKey, per_source: u32, all: u32) -> Router {
    Router::new()
        .route("/intake/leads/{source}/form", post(form))
        .route(
            "/intake/whatsapp/{source}",
            get(whatsapp_check).post(whatsapp_receive),
        )
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .with_state(State_ {
            pool,
            key: Arc::new(key),
            limiter: Arc::new(Limiter::new(per_source, all)),
        })
}

/// What the sender is told. Refusals are deliberately plain: a sender learns nothing about
/// which sources or pipelines exist.
pub(crate) fn status(error: &ActionError) -> StatusCode {
    match error {
        ActionError::Denied | ActionError::PluginDisabled => StatusCode::UNAUTHORIZED,
        ActionError::Invalid | ActionError::TooLarge => StatusCode::BAD_REQUEST,
        ActionError::NotFound | ActionError::Conflict => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn form(
    State(state): State<State_>,
    Path(source): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    if !state.limiter.allow(source) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let signature = headers
        .get("x-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match backbone_plugin_leads::intake::file_form(
        &state.pool,
        &state.key,
        source,
        &body,
        signature,
    )
    .await
    {
        Ok(report) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "filed": report.filed,
                "repeated": report.repeated,
            })),
        )
            .into_response(),
        Err(error) => status(&error).into_response(),
    }
}

/// Meta's address check for the WhatsApp webhook.
async fn whatsapp_check(
    State(state): State<State_>,
    Path(source): Path<Uuid>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let get = |name: &str| query.get(name).map_or("", String::as_str);
    match backbone_plugin_whatsapp::inbound::verify_challenge(
        &state.pool,
        &state.key,
        source,
        get("hub.mode"),
        get("hub.verify_token"),
        get("hub.challenge"),
    )
    .await
    {
        Ok(challenge) => (StatusCode::OK, challenge).into_response(),
        Err(error) => status(&error).into_response(),
    }
}

/// Messages and status callbacks from Meta, signed with the app secret.
async fn whatsapp_receive(
    State(state): State<State_>,
    Path(source): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match backbone_plugin_whatsapp::inbound::receive(
        &state.pool,
        &state.key,
        source,
        &body,
        signature,
    )
    .await
    {
        Ok(report) => (StatusCode::OK, axum::Json(report)).into_response(),
        Err(error) => status(&error).into_response(),
    }
}

#[cfg(test)]
mod tests;
