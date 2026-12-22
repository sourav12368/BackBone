//! Public intake routes. A request is trusted only because its body carries a valid HMAC
//! signature from a connected source (decision 0042); there is no cookie and no session.
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use backbone_core::actions::{ActionError, intake::FieldKey};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Largest request body accepted. A form submission is a few hundred bytes.
const BODY_MAX: usize = 64 * 1024;

#[derive(Clone)]
struct State_ {
    pool: PgPool,
    key: Arc<FieldKey>,
}

pub fn routes(pool: PgPool, key: FieldKey) -> Router {
    Router::new()
        .route("/intake/leads/{source}/form", post(form))
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .with_state(State_ {
            pool,
            key: Arc::new(key),
        })
}

/// What the sender is told. Refusals are deliberately plain: a sender learns nothing about
/// which sources or pipelines exist.
fn status(error: &ActionError) -> StatusCode {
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

#[cfg(test)]
mod tests;
