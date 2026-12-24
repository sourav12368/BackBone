use axum::{
    Router,
    body::Bytes,
    http::{HeaderValue, StatusCode},
    response::Response,
    routing::get,
};
#[cfg(test)]
mod http_tests;
mod sessions;
use axum::http::header;
use backbone_core::brand::Kit;
pub use sessions::shell;
use std::sync::{Arc, OnceLock};

fn stylesheet(bytes: Bytes) -> Response {
    use axum::response::IntoResponse;
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        bytes,
    )
        .into_response()
}

async fn app_css() -> Result<Response, StatusCode> {
    if cfg!(debug_assertions) {
        return tokio::fs::read("crates/web/assets/dist/app.css")
            .await
            .map(|bytes| {
                let mut response = stylesheet(Bytes::from(bytes));
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                response
            })
            .map_err(|_| StatusCode::NOT_FOUND);
    }
    static CACHED: OnceLock<Bytes> = OnceLock::new();
    if let Some(bytes) = CACHED.get() {
        return Ok(stylesheet(bytes.clone()));
    }
    let loaded = tokio::fs::read("assets/app.css")
        .await
        .map(Bytes::from)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let bytes = CACHED.get_or_init(|| loaded).clone();
    Ok(stylesheet(bytes))
}

#[test]
fn compiled_stylesheet_has_a_finite_cache_lifetime() {
    let response = stylesheet(Bytes::from_static(b"body {}"));
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "public, max-age=3600"
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/css; charset=utf-8"
    );
}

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

/// What a browser should be told about every response, whatever produced it, including
/// errors, redirects, JSON and downloads. Pages and assets that set their own value keep it
/// (a board page needs `script-src 'self'`); a response that sets nothing gets the strictest
/// default. Without this, a 404 or a body-limit refusal would leave the browser to guess.
const BASELINE: [(header::HeaderName, &str); 3] = [
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::REFERRER_POLICY, "same-origin"),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    ),
];

async fn baseline_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in BASELINE {
        if !headers.contains_key(&name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    response
}

/// Put the baseline headers on every response of `router`. Idempotent, so it is safe to apply
/// to a router that is later merged into a larger one that applies it again.
pub fn harden(router: Router) -> Router {
    router.layer(axum::middleware::map_response(baseline_headers))
}

fn liveness() -> Router {
    Router::new().route("/healthz", get(async || StatusCode::OK))
}

pub fn router(pool: backbone_core::db::PgPool) -> std::io::Result<Router> {
    let kit = load_kit().map_err(std::io::Error::other)?;
    Ok(harden(
        liveness()
            .merge(sessions::routes(pool.clone(), Arc::new(kit))?)
            .route("/assets/app.css", get(app_css))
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
            ),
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
