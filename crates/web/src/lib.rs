use axum::{Router, http::StatusCode, routing::get};
#[cfg(test)]
mod http_tests;
mod sessions;
#[cfg(test)]
use axum::body::Bytes;
use axum::http::header;
use backbone_core::brand::Kit;
pub use sessions::shell;
use std::sync::Arc;

pub fn load_kit() -> Result<Kit, &'static str> {
    let id = std::env::var("BRAND_KIT").unwrap_or_else(|_| "default".to_owned());
    Kit::load(
        std::path::Path::new("brand"),
        &id,
        include_str!("../locales/en-GB.ftl"),
    )
}

#[cfg(test)]
fn assets(kit: &Kit) -> Router {
    let css = Bytes::copy_from_slice(kit.css.as_bytes());
    let mut routes = Router::new().route(
        "/assets/theme.css",
        get(move || async move {
            (
                [
                    (header::CONTENT_TYPE, "text/css; charset=utf-8"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                css,
            )
        }),
    );
    if let Some(image) = &kit.logo {
        let bytes = Bytes::copy_from_slice(image);
        routes = routes.route(
            "/assets/logo.png",
            get(move || async move {
                (
                    [
                        (header::CONTENT_TYPE, "image/png"),
                        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    ],
                    bytes,
                )
            }),
        );
    }
    routes
}

fn liveness() -> Router {
    Router::new().route("/healthz", get(async || StatusCode::OK))
}

pub fn router(pool: backbone_core::db::PgPool) -> std::io::Result<Router> {
    let kit = load_kit().map_err(std::io::Error::other)?;
    Ok(liveness()
        .merge(sessions::routes(pool.clone(), Arc::new(kit))?)
        .route(
            "/assets/app.css",
            get(async || {
                let path = if cfg!(debug_assertions) {
                    "crates/web/assets/dist/app.css"
                } else {
                    "assets/app.css"
                };
                let bytes = tokio::fs::read(path)
                    .await
                    .map_err(|_| StatusCode::NOT_FOUND)?;
                Ok::<_, StatusCode>(([(header::CONTENT_TYPE, "text/css; charset=utf-8")], bytes))
            }),
        )
        .route(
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

#[cfg(test)]
mod brand_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn default_kit_resolves_every_plugin_and_serves_css() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
        let dictionary = include_str!("../locales/en-GB.ftl");
        assert!(Kit::load(&root, "../", dictionary).is_err());
        let kit = Kit::load(&root, "default", dictionary).unwrap();
        assert!(
            kit.text("vendor-credit")
                .unwrap()
                .contains(&kit.vendor.name)
        );
        for plugin in backbone_core::plugin::registry().unwrap().values() {
            assert!(!kit.text(&plugin.name).unwrap().is_empty());
        }
        let resp = assets(&kit)
            .oneshot(
                Request::get("/assets/theme.css")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}
