//! HTTP-level tests: a real router over a real database, driven with `tower`.
//!
//! These cover what the live CI fixture does not: refusals across roles and routes,
//! origin checks per route, and session fixation. Every refusal must also leave the
//! database unchanged.

use super::sessions;
use axum::{
    Router,
    body::Body,
    extract::connect_info::MockConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use backbone_core::{actions::install::testing, brand::Kit, db::PgPool};
use std::{net::SocketAddr, path::Path, sync::Arc};
use tower::ServiceExt;
use zeroize::Zeroizing;

const ORIGIN: &str = "http://localhost:8080";
const KEY: [u8; 32] = [23; 32];

fn app(pool: &PgPool) -> Router {
    let kit = Kit::load(
        Path::new("../../brand"),
        "default",
        include_str!("../locales/en-GB.ftl"),
    )
    .unwrap();
    sessions::build(
        pool.clone(),
        Arc::new(kit),
        ORIGIN.to_owned(),
        Zeroizing::new(KEY),
    )
    .unwrap()
    .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))))
}

struct Call<'a> {
    method: Method,
    path: &'a str,
    cookie: Option<&'a str>,
    origins: Vec<&'a str>,
    body: &'a str,
}

fn get<'a>(path: &'a str, cookie: Option<&'a str>) -> Call<'a> {
    Call {
        method: Method::GET,
        path,
        cookie,
        origins: Vec::new(),
        body: "",
    }
}

fn post<'a>(
    path: &'a str,
    cookie: Option<&'a str>,
    origins: Vec<&'a str>,
    body: &'a str,
) -> Call<'a> {
    Call {
        method: Method::POST,
        path,
        cookie,
        origins,
        body,
    }
}

async fn send(app: &Router, call: Call<'_>) -> (StatusCode, HeaderMap) {
    let mut request = Request::builder().method(call.method).uri(call.path);
    if let Some(cookie) = call.cookie {
        request = request.header(header::COOKIE, cookie);
    }
    for origin in call.origins {
        request = request.header(header::ORIGIN, origin);
    }
    let request = request
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(call.body.to_owned()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    (response.status(), response.headers().clone())
}

async fn send_multipart(
    app: &Router,
    path: &str,
    cookie: Option<&str>,
    origins: Vec<&str>,
    boundary: &str,
    body: Vec<u8>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(Method::POST).uri(path);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    for origin in origins {
        request = request.header(header::ORIGIN, origin);
    }
    let request = request
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

fn multipart_brand_body(
    boundary: &str,
    display_name: &str,
    accent_colour: &str,
    logo: Option<(&str, &[u8])>,
    remove_logo: bool,
) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in [
        ("display_name", display_name),
        ("accent_colour", accent_colour),
    ] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    if remove_logo {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"remove_logo\"\r\n\r\n1\r\n"
            )
            .as_bytes(),
        );
    }
    if let Some((filename, bytes)) = logo {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"logo\"; filename=\"{filename}\"\r\nContent-Type: image/png\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn test_png_with_metadata() -> Vec<u8> {
    fn chunk(kind: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(kind);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32fast::hash(&crc_input).to_be_bytes());
    }
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    // 1x1 8-bit grayscale
    chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0], &mut png);
    chunk(b"tEXt", b"Comment\0untrusted", &mut png);
    chunk(
        b"IDAT",
        &[
            0x78, 0x01, 0x01, 0x02, 0x00, 0xfd, 0xff, 0x00, 0x7f, 0x00, 0x81, 0x00, 0x80,
        ],
        &mut png,
    );
    chunk(b"IEND", &[], &mut png);
    png
}

/// Sign in as the installed owner and return the session cookie pair.
///
/// A code is checked after the password hash, which can queue behind other tests, so a
/// code generated just before a 30 second boundary may be stale on arrival. A refused
/// sign-in consumes nothing, so retry with a fresh code instead of flaking.
async fn sign_in(app: &Router, owner: &testing::Owner, cookie: Option<&str>) -> String {
    for attempt in 0..4 {
        let body = format!(
            "email={}&password={}&code={}",
            owner.email.replace('@', "%40"),
            owner.password,
            owner.code()
        );
        let (status, headers) = send(app, post("/sign-in", cookie, vec![ORIGIN], &body)).await;
        if status.is_success() || status.is_redirection() {
            let set = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
            return set.split(';').next().unwrap().to_owned();
        }
        assert!(
            attempt < 3 && status == StatusCode::UNAUTHORIZED,
            "{status}"
        );
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    unreachable!()
}

/// Rows a refused request must not change.
async fn snapshot(pool: &PgPool) -> (i64, i64, i64, i64, String) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM session),
                (SELECT count(*) FROM event),
                (SELECT count(*) FROM audit_entry),
                (SELECT count(*) FROM plugin_state WHERE enabled),
                (SELECT concat_ws('|',timezone,currency,week_start::text) FROM company)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_signed_in_person_without_the_capability_is_refused_on_every_protected_route(
    pool: PgPool,
) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;
    // The same request works while the person holds the capability, so the refusals
    // below are about the missing capability and not a malformed request.
    let (status, _) = send(
        &app,
        post(
            "/api/plugins",
            Some(&cookie),
            vec![ORIGIN],
            "plugin=my_work&enabled=true",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(&app, get("/admin/brand", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    // Withdraw privileges while the session stays live, as the CI fixture does.
    sqlx::query("UPDATE role SET superadmin=false WHERE superadmin")
        .execute(&pool)
        .await
        .unwrap();
    let before = snapshot(&pool).await;

    let toggle = "plugin=my_work&enabled=true";
    let region = "locale=en-GB&timezone=UTC&currency=GBP&week_start=1";
    let cases = [
        (
            post("/api/plugins", Some(&cookie), vec![ORIGIN], toggle),
            "toggle",
        ),
        (
            post("/settings/region", Some(&cookie), vec![ORIGIN], region),
            "region save",
        ),
    ];
    for (call, name) in cases {
        let (status, _) = send(&app, call).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name}");
    }
    let brand_body = multipart_brand_body("b1", "Denied Co", "#005b50", None, false);
    let (status, _, _) = send_multipart(
        &app,
        "/admin/brand",
        Some(&cookie),
        vec![ORIGIN],
        "b1",
        brand_body,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "brand save");
    let (status, _) = send(&app, get("/settings/region", Some(&cookie))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "region read");
    let (status, _) = send(&app, get("/admin/brand", Some(&cookie))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "brand read");
    for path in ["/people/00000000-0000-0000-0000-000000000009/export"] {
        let (status, _) = send(&app, get(path, Some(&cookie))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(snapshot(&pool).await, before);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn signed_out_requests_are_refused_without_side_effects(pool: PgPool) {
    let app = app(&pool);
    testing::install_owner(&pool, KEY).await;
    let before = snapshot(&pool).await;
    let region = "locale=en-GB&timezone=UTC&currency=GBP&week_start=1";
    let calls = [
        post(
            "/api/plugins",
            None,
            vec![ORIGIN],
            "plugin=my_work&enabled=true",
        ),
        post("/settings/region", None, vec![ORIGIN], region),
        post(
            "/gdpr/consent",
            None,
            vec![ORIGIN],
            "purpose=a&notice_version=v1",
        ),
        post("/gdpr/consent/withdraw", None, vec![ORIGIN], "purpose=a"),
        post("/admin/brand", None, vec![ORIGIN], ""),
        get("/admin/brand", None),
        get("/api/plugins", None),
        get("/menu", None),
        get("/app/leads", None),
        get("/gdpr/export", None),
        get("/gdpr/processing-register.csv", None),
        get("/gdpr/breach-register.csv", None),
    ];
    for call in calls {
        let path = call.path.to_owned();
        let (status, _) = send(&app, call).await;
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "{path}: {status}"
        );
    }
    assert_eq!(snapshot(&pool).await, before);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn every_state_changing_route_refuses_a_missing_foreign_null_or_duplicate_origin(
    pool: PgPool,
) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;
    let before = snapshot(&pool).await;
    let routes = [
        ("/sign-in", "email=a%40b.invalid&password=x&code=000000"),
        ("/sign-out", ""),
        ("/api/plugins", "plugin=my_work&enabled=true"),
        (
            "/settings/region",
            "locale=en-GB&timezone=UTC&currency=GBP&week_start=1",
        ),
        ("/password-reset", "email=owner%40example.invalid"),
        (
            "/password-reset/confirm",
            "email=a%40b.invalid&code=00&totp=000000&password=x",
        ),
        ("/gdpr/consent", "purpose=a&notice_version=v1"),
        ("/gdpr/consent/withdraw", "purpose=a"),
        ("/admin/brand", ""),
    ];
    let origin_sets: [Vec<&str>; 4] = [
        vec![],
        vec!["https://other.invalid"],
        vec!["null"],
        vec![ORIGIN, ORIGIN],
    ];
    for (path, body) in routes {
        for origins in &origin_sets {
            let (status, _) = send(&app, post(path, Some(&cookie), origins.clone(), body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path} with {origins:?}");
        }
    }
    assert_eq!(snapshot(&pool).await, before);
    // The session survived all of that.
    let (status, _) = send(&app, get("/api/plugins", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn sign_in_never_adopts_a_cookie_the_client_supplied(pool: PgPool) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let planted = format!("__Host-session={}", "ab".repeat(32));

    let issued = sign_in(&app, &owner, Some(&planted)).await;
    assert_ne!(issued, planted);
    let (status, _) = send(&app, get("/api/plugins", Some(&planted))).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "planted cookie must not authenticate"
    );
    let (status, _) = send(&app, get("/api/plugins", Some(&issued))).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_reset_request_looks_the_same_for_known_and_unknown_addresses(pool: PgPool) {
    let app = app(&pool);
    testing::install_owner(&pool, KEY).await;
    let known = "email=owner%40example.invalid";
    let unknown = "email=nobody%40example.invalid";
    let (a, a_headers) = send(&app, post("/password-reset", None, vec![ORIGIN], known)).await;
    let (b, b_headers) = send(&app, post("/password-reset", None, vec![ORIGIN], unknown)).await;
    assert_eq!(a, b);
    assert_eq!(
        a_headers.get(header::LOCATION),
        b_headers.get(header::LOCATION)
    );
    assert_eq!(
        a_headers.get(header::CONTENT_TYPE),
        b_headers.get(header::CONTENT_TYPE)
    );
    // Only the known address left a record; the unknown one left nothing behind.
    let (requests, events): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM password_reset),
                (SELECT count(*) FROM event WHERE kind='password.requested')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((requests, events), (1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn reset_requests_are_throttled_per_address_without_changing_the_response(pool: PgPool) {
    let app = app(&pool);
    testing::install_owner(&pool, KEY).await;
    let body = "email=owner%40example.invalid";
    let mut seen = Vec::new();
    for _ in 0..10 {
        let (status, headers) = send(&app, post("/password-reset", None, vec![ORIGIN], body)).await;
        seen.push((status, headers.get(header::LOCATION).cloned()));
    }
    assert!(seen.windows(2).all(|pair| pair[0] == pair[1]), "{seen:?}");
    // Eight per minute per address are honoured; the rest are dropped silently.
    let issued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='password.requested'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(issued, 8);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn owner_downloads_the_breach_register_as_a_no_store_attachment(pool: PgPool) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;
    let (status, headers) = send(&app, get("/gdpr/breach-register.csv", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"breach-register.csv\""
    );
}

async fn body_text(app: &Router, path: &str, cookie: Option<&str>) -> (StatusCode, String) {
    let mut request = Request::get(path).header(header::ACCEPT, "text/html");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_signed_in_frame_needs_a_live_session(pool: PgPool) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;

    // A live session with no plugins switched on still gets the frame, with no plugin links.
    for path in ["/menu", "/settings/region", "/gdpr/consent"] {
        let (status, body) = body_text(&app, path, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(body.contains("/sign-out"), "{path} has no frame");
        assert!(!body.contains(r#"href="/app/"#), "{path} links a plugin");
    }
    let (status, _) = body_text(&app, "/app/my_work", Some(&cookie)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a plugin that is off has no page"
    );

    // An expired session gets the sign-in page, not the frame.
    sqlx::query("UPDATE session SET expires_at = clock_timestamp() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    for path in ["/menu", "/app/my_work", "/settings/region", "/gdpr/consent"] {
        let (status, body) = body_text(&app, path, Some(&cookie)).await;
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "expired {path}: {status}"
        );
        assert!(
            !body.contains("/sign-out"),
            "expired {path} shows the frame"
        );
    }

    // So does a revoked one. A code cannot be reused, so revive the same session first.
    sqlx::query("UPDATE session SET expires_at = clock_timestamp() + interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, _) = body_text(&app, "/menu", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    sqlx::query("DELETE FROM session")
        .execute(&pool)
        .await
        .unwrap();
    for path in ["/menu", "/app/my_work"] {
        let (status, body) = body_text(&app, path, Some(&cookie)).await;
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "revoked {path}: {status}"
        );
        assert!(
            !body.contains("/sign-out"),
            "revoked {path} shows the frame"
        );
    }
    let (status, _) = body_text(&app, "/menu", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// A storage fault while reading the menu must never fall back to a signed-in frame:
/// the person gets the retry page instead of a menu that says they have no tools.
#[sqlx::test(migrations = "../../migrations/core")]
async fn a_menu_storage_fault_shows_the_retry_page(pool: PgPool) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;

    sqlx::raw_sql("ALTER TABLE session RENAME TO session_unavailable")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = body_text(&app, "/menu", Some(&cookie)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("Try again in a moment"));
    assert!(!body.contains("/sign-out"), "storage fault shows the frame");
    assert!(!body.contains(r#"href="/menu""#));
}

async fn get_bytes(
    app: &Router,
    path: &str,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::get(path);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn brand_settings_update_reflects_in_shell_theme_and_logo_without_partial_apply(
    pool: PgPool,
) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;

    // Initial state uses kit defaults and has no logo.
    let (status, body) = body_text(&app, "/admin/brand", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#"value="Workspace""#));
    assert!(body.contains(r##"value="#005b50""##));
    assert_eq!(body.matches("<h1").count(), 1);
    let (logo_status, _, _) = get_bytes(&app, "/assets/logo.png", Some(&cookie)).await;
    assert_eq!(logo_status, StatusCode::NOT_FOUND);
    let (css_status, css_headers, css_bytes) =
        get_bytes(&app, "/assets/theme.css", Some(&cookie)).await;
    assert_eq!(css_status, StatusCode::OK);
    assert_eq!(css_headers[header::CACHE_CONTROL], "no-store");
    assert!(
        std::str::from_utf8(&css_bytes)
            .unwrap()
            .contains("--color-primary:#005b50;")
    );

    // An invalid update (low-contrast accent) is refused and changes nothing.
    let before = snapshot(&pool).await;
    let bad_body = multipart_brand_body(
        "bad-boundary",
        "Bad Update",
        "#ff0000",
        Some(("logo.png", &test_png_with_metadata())),
        false,
    );
    let (bad_status, _, bad_resp) = send_multipart(
        &app,
        "/admin/brand",
        Some(&cookie),
        vec![ORIGIN],
        "bad-boundary",
        bad_body,
    )
    .await;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST);
    let bad_html = String::from_utf8(bad_resp).unwrap();
    assert!(bad_html.contains(r#"role="alert""#));
    assert_eq!(snapshot(&pool).await, before);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM brand_override")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);

    // A valid update saves name, accent colour and metadata-stripped PNG, and updates shell + assets.
    let good_body = multipart_brand_body(
        "good-boundary",
        "Northwind Co",
        "#1D4ED8",
        Some(("logo.png", &test_png_with_metadata())),
        false,
    );
    let (ok_status, _, ok_resp) = send_multipart(
        &app,
        "/admin/brand",
        Some(&cookie),
        vec![ORIGIN],
        "good-boundary",
        good_body,
    )
    .await;
    assert_eq!(ok_status, StatusCode::OK);
    let ok_html = String::from_utf8(ok_resp).unwrap();
    assert!(ok_html.contains(r#"role="status""#));
    assert!(ok_html.contains("Northwind Co"));

    for path in ["/menu", "/settings/region", "/sign-in"] {
        let (st, html) = body_text(&app, path, Some(&cookie)).await;
        assert_eq!(st, StatusCode::OK, "{path}");
        assert!(
            html.contains("Northwind Co"),
            "{path} missing overridden brand"
        );
        assert!(
            html.contains(r#"src="/assets/logo.png""#),
            "{path} missing logo"
        );
    }

    let (css_status, css_headers, css_bytes) =
        get_bytes(&app, "/assets/theme.css", Some(&cookie)).await;
    assert_eq!(css_status, StatusCode::OK);
    assert_eq!(css_headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(css_headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(
        std::str::from_utf8(&css_bytes)
            .unwrap()
            .contains("--color-primary:#1d4ed8;")
    );

    let (logo_status, logo_headers, logo_bytes) =
        get_bytes(&app, "/assets/logo.png", Some(&cookie)).await;
    assert_eq!(logo_status, StatusCode::OK);
    assert_eq!(logo_headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(logo_headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(logo_headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(logo_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(!logo_bytes.windows(4).any(|w| w == b"tEXt"));

    // Updating name/colour without choosing a file preserves the uploaded logo.
    let keep_body = multipart_brand_body(
        "keep-boundary",
        "Northwind Group",
        "#005b50",
        Some(("", b"")),
        false,
    );
    let (keep_status, _, _) = send_multipart(
        &app,
        "/admin/brand",
        Some(&cookie),
        vec![ORIGIN],
        "keep-boundary",
        keep_body,
    )
    .await;
    assert_eq!(keep_status, StatusCode::OK);
    let (kept_logo_status, _, _) = get_bytes(&app, "/assets/logo.png", Some(&cookie)).await;
    assert_eq!(kept_logo_status, StatusCode::OK);

    // Removing the logo falls back to the text name in the shell and returns 404 on /assets/logo.png.
    let remove_body =
        multipart_brand_body("remove-boundary", "Northwind Group", "#005b50", None, true);
    let (rm_status, _, _) = send_multipart(
        &app,
        "/admin/brand",
        Some(&cookie),
        vec![ORIGIN],
        "remove-boundary",
        remove_body,
    )
    .await;
    assert_eq!(rm_status, StatusCode::OK);
    let (rm_logo_status, _, _) = get_bytes(&app, "/assets/logo.png", Some(&cookie)).await;
    assert_eq!(rm_logo_status, StatusCode::NOT_FOUND);
    let (_, menu_html) = body_text(&app, "/menu", Some(&cookie)).await;
    assert!(menu_html.contains("Northwind Group"));
    assert!(!menu_html.contains(r#"src="/assets/logo.png""#));

    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='brand.changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.brand_update' AND before IS NULL AND after IS NULL)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (3, 3));
}

async fn deployed_app_pool(pool: &PgPool) -> PgPool {
    use sqlx::postgres::PgPoolOptions;
    let script = include_str!("../../../deploy/init-app.sh");
    let body = script
        .split("<<'SQL'\n")
        .nth(1)
        .and_then(|rest| rest.split("\nSQL\n").next())
        .unwrap();
    let statements: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("--") && !l.starts_with('\\'))
        .collect::<Vec<_>>()
        .join("\n");
    sqlx::raw_sql(
        "DO $$ BEGIN CREATE ROLE app NOLOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    for statement in statements.split(';') {
        let statement = statement.trim();
        if statement.starts_with("GRANT") || statement.starts_with("REVOKE") {
            sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
                .execute(pool)
                .await
                .unwrap();
        }
    }
    PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn brand_routes_work_as_deployed_app_role_for_anonymous_expired_and_authenticated_requests(
    pool: PgPool,
) {
    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);

    // Anonymous requests succeed with kit defaults under SET ROLE app.
    let (status, html) = body_text(&router, "/sign-in", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Workspace"));
    let (css_status, _, css_bytes) = get_bytes(&router, "/assets/theme.css", None).await;
    assert_eq!(css_status, StatusCode::OK);
    assert!(
        std::str::from_utf8(&css_bytes)
            .unwrap()
            .contains("--color-primary:#005b50;")
    );
    let (logo_status, _, _) = get_bytes(&router, "/assets/logo.png", None).await;
    assert_eq!(logo_status, StatusCode::NOT_FOUND);

    // Authenticated owner signs in and saves a brand override under SET ROLE app.
    let cookie = sign_in(&router, &owner, None).await;
    let (status, _) = send(&router, get("/admin/brand", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    let save_body = multipart_brand_body(
        "app-role-boundary",
        "Deployed Web Co",
        "#1d4ed8",
        Some(("logo.png", &test_png_with_metadata())),
        false,
    );
    let (save_status, _, _) = send_multipart(
        &router,
        "/admin/brand",
        Some(&cookie),
        vec![ORIGIN],
        "app-role-boundary",
        save_body,
    )
    .await;
    assert_eq!(save_status, StatusCode::OK);

    // Authenticated rendering reflects the saved override.
    let (menu_status, menu_html) = body_text(&router, "/menu", Some(&cookie)).await;
    assert_eq!(menu_status, StatusCode::OK);
    assert!(menu_html.contains("Deployed Web Co"));
    assert!(menu_html.contains(r#"src="/assets/logo.png""#));

    // Anonymous rendering after save reflects the override without ungranted columns.
    let (anon_status, anon_html) = body_text(&router, "/sign-in", None).await;
    assert_eq!(anon_status, StatusCode::OK);
    assert!(anon_html.contains("Deployed Web Co"));
    let (css_status, _, css_bytes) = get_bytes(&router, "/assets/theme.css", None).await;
    assert_eq!(css_status, StatusCode::OK);
    assert!(
        std::str::from_utf8(&css_bytes)
            .unwrap()
            .contains("--color-primary:#1d4ed8;")
    );
    let (logo_status, _, _) = get_bytes(&router, "/assets/logo.png", None).await;
    assert_eq!(logo_status, StatusCode::OK);

    // Expired session rendering succeeds under SET ROLE app and shows the sign-in screen.
    sqlx::query("UPDATE session SET expires_at = clock_timestamp() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let (exp_status, exp_html) = body_text(&router, "/menu", Some(&cookie)).await;
    assert_eq!(exp_status, StatusCode::UNAUTHORIZED);
    assert!(exp_html.contains("Deployed Web Co"));
    let (exp_css_status, _, _) = get_bytes(&router, "/assets/theme.css", Some(&cookie)).await;
    assert_eq!(exp_css_status, StatusCode::OK);
    let (exp_logo_status, _, _) = get_bytes(&router, "/assets/logo.png", Some(&cookie)).await;
    assert_eq!(exp_logo_status, StatusCode::OK);
}
