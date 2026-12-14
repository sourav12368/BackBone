use axum::{Router, http::StatusCode, routing::get};
mod sessions;

fn liveness() -> Router {
    Router::new().route("/healthz", get(async || StatusCode::OK))
}

pub fn router(pool: backbone_core::db::PgPool) -> std::io::Result<Router> {
    Ok(liveness().merge(sessions::routes(pool.clone())?).route(
        "/readyz",
        get(move || async move {
            match tokio::time::timeout(
                std::time::Duration::from_secs(3),
                backbone_core::db::ready(&pool),
            )
            .await
            {
                Ok(true) => StatusCode::OK,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            }
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn liveness_is_empty_and_independent_of_storage() {
        let request = Request::get("/healthz").body(Body::empty()).unwrap();
        let response = liveness().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(to_bytes(response.into_body(), 0).await.unwrap().is_empty());
    }
}
