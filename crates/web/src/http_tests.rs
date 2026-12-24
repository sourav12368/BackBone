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
    crate::harden(
        sessions::build(
            pool.clone(),
            Arc::new(kit),
            ORIGIN.to_owned(),
            Zeroizing::new(KEY),
        )
        .unwrap(),
    )
    .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))))
}

struct Call<'a> {
    method: Method,
    path: &'a str,
    cookie: Option<&'a str>,
    origins: Vec<&'a str>,
    body: &'a str,
    accept: Option<&'a str>,
}

impl Call<'_> {
    fn wants_json(mut self) -> Self {
        self.accept = Some("application/json");
        self
    }
    fn wants_html(mut self) -> Self {
        self.accept = Some("text/html");
        self
    }
}

fn get<'a>(path: &'a str, cookie: Option<&'a str>) -> Call<'a> {
    Call {
        method: Method::GET,
        path,
        cookie,
        origins: Vec::new(),
        body: "",
        accept: None,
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
        accept: None,
    }
}

async fn send(app: &Router, call: Call<'_>) -> (StatusCode, HeaderMap) {
    let (status, headers, _) = send_bytes(app, call).await;
    (status, headers)
}

async fn send_bytes(app: &Router, call: Call<'_>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(call.method).uri(call.path);
    if let Some(cookie) = call.cookie {
        request = request.header(header::COOKIE, cookie);
    }
    for origin in call.origins {
        request = request.header(header::ORIGIN, origin);
    }
    if let Some(accept) = call.accept {
        request = request.header(header::ACCEPT, accept);
    }
    let request = request
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(call.body.to_owned()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 2_000_000)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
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
static TEST_SIGN_IN_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

async fn sign_in(app: &Router, owner: &testing::Owner, cookie: Option<&str>) -> String {
    let _slot = TEST_SIGN_IN_SLOTS.acquire().await.unwrap();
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
            // The session cookie is host-locked, script-proof and never sent cross-site.
            assert!(set.starts_with("__Host-session="), "{set}");
            for flag in ["Secure", "HttpOnly", "SameSite=Strict", "Path=/"] {
                assert!(set.contains(flag), "session cookie lacks {flag}: {set}");
            }
            assert!(!set.contains("Domain="), "{set}");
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
    let (status, _, page) = send_bytes(&app, get("/admin/brand", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    // The strict content security policy refuses inline scripts, so a page carries none, and its
    // title is plain text.
    let page = String::from_utf8_lossy(&page);
    assert!(!page.contains("<script nonce"), "{page}");
    assert!(
        !page.contains("<!>") || !page.contains("<title>") || {
            let title = &page[page.find("<title>").unwrap()..page.find("</title>").unwrap()];
            !title.contains("<!")
        }
    );
    let (status, _) = send(&app, get("/admin/people", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, get("/admin/activity", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, get("/gdpr/breach-register.pdf", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, get("/admin/gdpr", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, get("/admin/gdpr/retention", Some(&cookie))).await;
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
        (
            post(
                "/admin/people/invite",
                Some(&cookie),
                vec![ORIGIN],
                "name=Denied&email=denied%40example.invalid",
            ),
            "people invite",
        ),
        (
            post(
                "/admin/people/00000000-0000-0000-0000-000000000009/deactivate",
                Some(&cookie),
                vec![ORIGIN],
                "confirm=1",
            ),
            "people deactivate",
        ),
        (
            post(
                "/admin/people/00000000-0000-0000-0000-000000000009/erase",
                Some(&cookie),
                vec![ORIGIN],
                "confirm_email=denied%40example.invalid&reason=Left&code=000000",
            ),
            "people erase",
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
    let (status, _) = send(&app, get("/admin/people", Some(&cookie))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "people read");
    let (status, _) = send(&app, get("/admin/activity", Some(&cookie))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "activity read");
    let (status, _) = send(&app, get("/admin/gdpr", Some(&cookie))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "gdpr tools read");
    let (status, _) = send(&app, get("/admin/gdpr/retention", Some(&cookie))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "gdpr retention read");
    for path in [
        "/people/00000000-0000-0000-0000-000000000009/export",
        "/gdpr/breach-register.pdf",
    ] {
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
        post(
            "/admin/people/invite",
            None,
            vec![ORIGIN],
            "name=A&email=a%40example.invalid",
        ),
        post(
            "/admin/people/00000000-0000-0000-0000-000000000009/deactivate",
            None,
            vec![ORIGIN],
            "confirm=1",
        ),
        post(
            "/admin/people/00000000-0000-0000-0000-000000000009/erase",
            None,
            vec![ORIGIN],
            "confirm_email=a%40example.invalid&reason=Left&code=000000",
        ),
        post(
            "/admin/plugins",
            None,
            vec![ORIGIN],
            "role_id=00000000-0000-0000-0000-000000000009&plugin=my_work&available=false",
        ),
        post("/theme", None, vec![ORIGIN], "theme=dark"),
        get("/admin/brand", None),
        get("/admin/people", None),
        get("/admin/plugins", None),
        get("/admin/activity", None),
        get("/admin/gdpr", None),
        get("/admin/gdpr/retention", None),
        get("/api/plugins", None),
        get("/menu", None),
        get("/app/leads", None),
        get("/gdpr/export", None),
        get("/gdpr/processing-register.csv", None),
        get("/gdpr/breach-register.csv", None),
        get("/gdpr/breach-register.pdf", None),
        get("/gdpr/dpia-register.csv", None),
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
        ("/accept-invite", "email=a%40b.invalid&code=00"),
        (
            "/accept-invite/complete",
            "email=a%40b.invalid&challenge=00&totp=000000&password=x",
        ),
        ("/gdpr/consent", "purpose=a&notice_version=v1"),
        ("/gdpr/consent/withdraw", "purpose=a"),
        ("/admin/brand", ""),
        ("/admin/people/invite", "name=A&email=a%40example.invalid"),
        (
            "/admin/people/00000000-0000-0000-0000-000000000009/resend",
            "",
        ),
        (
            "/admin/people/00000000-0000-0000-0000-000000000009/deactivate",
            "confirm=1",
        ),
        (
            "/admin/people/00000000-0000-0000-0000-000000000009/erase",
            "confirm_email=a%40example.invalid&reason=Left&code=000000",
        ),
        (
            "/admin/plugins",
            "role_id=00000000-0000-0000-0000-000000000009&plugin=my_work&available=false",
        ),
        ("/theme", "theme=dark"),
        // Plugin screens post through one registry, and uploads have their own route.
        ("/app/projects/do/task_save", ""),
        ("/app/leads/do/lead_new", ""),
        ("/app/finance/do/payment_record", ""),
        ("/app/projects/upload", ""),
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
async fn sign_in_and_reset_use_the_socket_peer_until_proxy_trust_is_configured(pool: PgPool) {
    let router = app(&pool);
    testing::install_owner(&pool, KEY).await;
    for route in ["/sign-in", "/password-reset"] {
        for i in 0..62 {
            let peer = SocketAddr::from(([192, 0, 2, if i == 61 { 2 } else { 1 }], 4000));
            let email = if i >= 60 {
                "owner".to_string()
            } else {
                format!("synthetic{i}")
            };
            let mut body = format!("email={email}%40example.invalid");
            if route == "/sign-in" {
                body.push_str("&password=invalid&code=000000");
            }
            let request = Request::post(route)
                .extension(axum::extract::ConnectInfo(peer))
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("x-forwarded-for", format!("198.51.100.{}", i + 1))
                .body(Body::from(body))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            if route == "/sign-in" {
                assert_eq!(response.status() == StatusCode::TOO_MANY_REQUESTS, i == 60);
            } else {
                assert_eq!(response.status(), StatusCode::SEE_OTHER);
                if i >= 60 {
                    let issued: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM event WHERE kind='password.requested'",
                    )
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    assert_eq!(issued, if i == 60 { 0 } else { 1 });
                }
            }
        }
    }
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

#[sqlx::test(migrations = "../../migrations/core")]
async fn owner_downloads_the_breach_register_pdf_with_scope_audit_and_rate_limit(pool: PgPool) {
    use backbone_core::actions::{
        Ctx,
        breach::{self, BreachFields, FollowUp},
    };

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let app = app(&app_pool);
    let cookie = sign_in(&app, &owner, None).await;
    let raw_token = cookie.strip_prefix("__Host-session=").unwrap();
    let owner_hash = backbone_core::actions::sessions::digest(raw_token).unwrap();
    let ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    let (actor_id, company_id): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT id, company_id FROM person WHERE email='owner@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();

    // Seed a realistic synthetic non-ASCII breach in the owner's company and a
    // second company's breach to prove company scope holds over HTTP.
    let fields = BreachFields {
        aware_at: "2026-12-19T10:00:00Z".to_owned(),
        incident_started_at: Some("2026-12-19T08:00:00Z".to_owned()),
        incident_ended_at: None,
        title: "Paie Müller — Łódź (£12 500 / €14 200)".to_owned(),
        nature: vec!["confidentiality".to_owned()],
        description: "Accès erroné aux relevés de congés à München & Zürich.".to_owned(),
        systems_affected: vec!["paie".to_owned()],
        data_categories: vec!["données de rémunération".to_owned()],
        approx_data_subjects: Some(18),
        approx_records: Some(18),
        likely_consequences: "Exposition limitée aux équipes internes.".to_owned(),
        containment: "Accès révoqué et mots de passe réinitialisés.".to_owned(),
        remediation: Some("Revue trimestrielle des rôles.".to_owned()),
        processing_role: "controller".to_owned(),
        controller_contact: None,
        privacy_contact: "dpo@example.invalid".to_owned(),
        risk_assessment: "risk".to_owned(),
        authority_decision: "notify".to_owned(),
        authority_rationale: Some("Risque potentiel pour la confidentialité.".to_owned()),
        authority_notified_at: Some("2026-12-20T05:00:00Z".to_owned()),
        authority_reference: Some("CNIL-REF-42".to_owned()),
        individuals_decision: "no_notify".to_owned(),
        individuals_rationale: Some("Risque élevé écarté après révocation immédiate.".to_owned()),
        individuals_notified_at: None,
        individuals_reference: None,
        status: "under_review".to_owned(),
        owner_id: actor_id,
        review_due_on: Some("2026-12-23".to_owned()),
        follow_ups: vec![FollowUp {
            action: "Vérifier les accès paie".to_owned(),
            due_on: "2026-12-30".to_owned(),
            done: false,
        }],
    };
    breach::record(&ctx, fields).await.unwrap();

    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Foreign Co','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(actor_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO breach_incident (id,created_by,company_id,aware_at_original,aware_at,title,
            nature,description,systems_affected,data_categories,likely_consequences,containment,
            processing_role,privacy_contact,risk_assessment,authority_decision,
            individuals_decision,status,owner_id)
         VALUES ($1,$2,$3,now(),now(),'Foreign breach',ARRAY['integrity'],'d',ARRAY['s'],
            ARRAY['c'],'l','c','controller','p@example.invalid','unlikely','pending','pending',
            'open',$2)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(actor_id)
    .bind(other_company)
    .execute(&pool)
    .await
    .unwrap();

    let (status, headers, body) =
        send_bytes(&app, get("/gdpr/breach-register.pdf", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"breach-register.pdf\""
    );
    assert!(body.starts_with(b"%PDF-"));
    assert!(String::from_utf8_lossy(&body).trim_end().ends_with("%%EOF"));

    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.breach_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 1);

    // A team-scoped admin.settings user is refused with 403 and writes no audit entry.
    let staff_id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$3,'Team Admin','team.settings@example.invalid','active')",
    )
    .bind(staff_id)
    .bind(company_id)
    .bind(actor_id)
    .execute(&pool)
    .await
    .unwrap();
    let role_id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id,created_by,name,superadmin) VALUES ($1,$2,'Team Admin',false)",
    )
    .bind(role_id)
    .bind(actor_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         VALUES ($1,$2,$3,'admin.settings','team')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(actor_id)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_role (id,created_by,person_id,role_id) VALUES ($1,$2,$3,$4)")
        .bind(uuid::Uuid::now_v7())
        .bind(actor_id)
        .bind(staff_id)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    let team_raw = "22".repeat(32);
    let team_hash = backbone_core::actions::sessions::digest(&team_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES ($1,$2,$2,$3,clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(staff_id)
    .bind(&team_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let team_cookie = format!("__Host-session={team_raw}");
    let (denied_status, _, denied_body) =
        send_bytes(&app, get("/gdpr/breach-register.pdf", Some(&team_cookie))).await;
    assert_eq!(denied_status, StatusCode::FORBIDDEN);
    assert!(denied_body.is_empty());

    // Rate limit: 8 downloads per session per minute succeed, the 9th returns 429.
    for attempt in 2..=8 {
        let (st, _, _) = send_bytes(&app, get("/gdpr/breach-register.pdf", Some(&cookie))).await;
        assert_eq!(st, StatusCode::OK, "attempt {attempt}");
    }
    let (limited, _, _) = send_bytes(&app, get("/gdpr/breach-register.pdf", Some(&cookie))).await;
    assert_eq!(limited, StatusCode::TOO_MANY_REQUESTS);

    let audits_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.breach_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits_after, 8);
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
    let (icon_status, icon_headers, _) = get_bytes(&app, "/favicon.ico", Some(&cookie)).await;
    assert!(icon_status.is_success());
    assert_eq!(icon_headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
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

async fn post_text(
    app: &Router,
    path: &str,
    cookie: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ORIGIN, ORIGIN);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

/// Wait out the end of a 30 second step so a fresh code stays valid for the request.
async fn settle_step() {
    while std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 30
        > 24
    {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

async fn clear_step_up(pool: &PgPool, email: &str) {
    sqlx::query(
        "UPDATE totp SET last_totp_step = 0
         WHERE person_id = (SELECT id FROM person WHERE email = $1)",
    )
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    settle_step().await;
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn people_management_lifecycle_safeguards_and_history_preservation(pool: PgPool) {
    use backbone_core::actions::{self, Ctx, erase, people, roles};

    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    settle_step().await;
    let cookie = sign_in(&app, &owner, None).await;
    let owner_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM person WHERE email = 'owner@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();

    // Initial people page shows the signed-in owner and links from /menu.
    let (menu_status, menu_html) = body_text(&app, "/menu", Some(&cookie)).await;
    assert_eq!(menu_status, StatusCode::OK);
    assert!(menu_html.contains(r#"href="/admin/people""#));
    let (status, html) = body_text(&app, "/admin/people", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("owner@example.invalid"));
    assert_eq!(html.matches("<h1").count(), 1);

    // Invalid invite returns 400 with alert and changes nothing.
    let before = snapshot(&pool).await;
    let (status, html) = post_text(
        &app,
        "/admin/people/invite",
        Some(&cookie),
        "name=&email=not-an-email",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains(r#"role="alert""#));
    assert_eq!(snapshot(&pool).await, before);

    // Valid invite succeeds, shows in /admin/people, and is selectable for #64 role assignment.
    let (status, html) = post_text(
        &app,
        "/admin/people/invite",
        Some(&cookie),
        "name=Asha+Rao&email=Asha%40example.invalid",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="status""#));
    assert!(html.contains("Asha Rao"));
    assert!(html.contains("asha@example.invalid"));

    // Duplicate invite returns 409 conflict without leaking or mutating.
    let before_dup = snapshot(&pool).await;
    let (status, html) = post_text(
        &app,
        "/admin/people/invite",
        Some(&cookie),
        "name=Duplicate&email=ASHA%40example.invalid",
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains(r#"role="alert""#));
    assert_eq!(snapshot(&pool).await, before_dup);

    let asha_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM person WHERE email = 'asha@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let raw_token = cookie.split_once('=').unwrap().1;
    let session_hash = backbone_core::actions::sessions::digest(raw_token).unwrap();
    let ctx = Ctx {
        pool: &pool,
        session_hash: &session_hash,
    };
    let people_rows = people::list(&ctx).await.unwrap();
    assert!(
        people_rows
            .iter()
            .any(|r| r.id == asha_id && r.status == "invited")
    );
    let staff_role = actions::run::<roles::Save>(
        &ctx,
        roles::RoleInput {
            id: None,
            name: "Coordinator".to_owned(),
            grid: vec![roles::Cell {
                capability: "leads.view".to_owned(),
                level: roles::Level::Own,
            }],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &ctx,
        roles::AssignInput {
            person: asha_id,
            role: staff_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let (_, html) = body_text(&app, "/admin/people", Some(&cookie)).await;
    assert!(html.contains("Coordinator"));

    // Deactivating without confirmation is refused with 400 and writes nothing.
    let before_deact = snapshot(&pool).await;
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{asha_id}/deactivate"),
        Some(&cookie),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains(r#"role="alert""#));
    assert_eq!(snapshot(&pool).await, before_deact);

    // Self-deactivation (last active owner) is refused with 403 and writes nothing.
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{owner_id}/deactivate"),
        Some(&cookie),
        "confirm=1",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(html.contains(r#"role="alert""#));
    assert_eq!(snapshot(&pool).await, before_deact);

    // Confirmed deactivation succeeds and preserves profile, roles and history.
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{asha_id}/deactivate"),
        Some(&cookie),
        "confirm=1",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="status""#));
    assert!(html.contains("Inactive"));
    assert!(html.contains("Asha Rao"));

    // Erasure safeguards: self/owner is 403, wrong confirmation email is 400, replayed TOTP is 400.
    let before_erase = snapshot(&pool).await;
    let owner_code = owner.code();
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{owner_id}/erase"),
        Some(&cookie),
        &format!("confirm_email=owner%40example.invalid&reason=Test+owner&code={owner_code}"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(html.contains(r#"role="alert""#));

    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{asha_id}/erase"),
        Some(&cookie),
        &format!("confirm_email=wrong%40example.invalid&reason=Left+company&code={owner_code}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains(r#"role="alert""#));

    // Fresh code replay (same step already used for sign-in) is refused with StepUp (400).
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{asha_id}/erase"),
        Some(&cookie),
        &format!("confirm_email=asha%40example.invalid&reason=Left+company&code={owner_code}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains(r#"role="alert""#));
    assert_eq!(snapshot(&pool).await, before_erase);

    // Legal hold blocks erasure with 409 Conflict without touching the person.
    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: asha_id,
            hold: true,
            reason: "Legal hold test".to_owned(),
        },
    )
    .await
    .unwrap();
    clear_step_up(&pool, "owner@example.invalid").await;
    let before_held = snapshot(&pool).await;
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{asha_id}/erase"),
        Some(&cookie),
        &format!(
            "confirm_email=asha%40example.invalid&reason=Left+company&code={}",
            owner.code()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains(r#"role="alert""#));
    assert!(html.contains("Legal hold"));
    assert_eq!(snapshot(&pool).await, before_held);

    // Release hold and perform confirmed GDPR erasure with fresh step-up code.
    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: asha_id,
            hold: false,
            reason: "Hold lifted".to_owned(),
        },
    )
    .await
    .unwrap();
    clear_step_up(&pool, "owner@example.invalid").await;
    let (status, html) = post_text(
        &app,
        &format!("/admin/people/{asha_id}/erase"),
        Some(&cookie),
        &format!(
            "confirm_email=asha%40example.invalid&reason=Erasure+requested&code={}",
            owner.code()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="status""#));
    assert!(!html.contains("asha@example.invalid"));
    assert!(!html.contains("Asha Rao"));

    // #123: person is anonymized, person_erasure is recorded, and all prior event/audit history stays intact.
    let (anonymized, erasures, events, audits): (bool, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT anonymized_at IS NOT NULL FROM person WHERE id = $1),
                (SELECT count(*) FROM person_erasure WHERE person_id = $1),
                (SELECT count(*) FROM event WHERE subject = $1),
                (SELECT count(*) FROM audit_entry WHERE subject = $1 AND before IS NULL AND after IS NULL)",
    )
    .bind(asha_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(anonymized);
    assert_eq!(erasures, 1);
    assert_eq!(events, 6);
    assert_eq!(audits, 6);

    // Repeated erasure attempts hit the per-session rate limit (8/min -> 9th is 429).
    let target2 = actions::run::<people::Invite>(
        &ctx,
        people::InviteInput {
            name: "Second Person".to_owned(),
            email: "second@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    for attempt in 0..4 {
        let (st, body) = post_text(
            &app,
            &format!("/admin/people/{target2}/erase"),
            Some(&cookie),
            "confirm_email=wrong%40example.invalid&reason=Test&code=000000",
        )
        .await;
        if attempt < 3 {
            assert_eq!(st, StatusCode::BAD_REQUEST, "attempt {attempt}");
        } else {
            assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "attempt {attempt}");
            assert!(body.contains(r#"role="alert""#));
        }
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn people_routes_work_as_deployed_app_role_for_anonymous_expired_and_authenticated_requests(
    pool: PgPool,
) {
    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);

    // Anonymous requests to /admin/people are refused without side effects.
    let (anon_status, _) = body_text(&router, "/admin/people", None).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);

    // Authenticated owner executes invite, deactivate (confirmed) and erase (confirmed) under SET ROLE app.
    let cookie = sign_in(&router, &owner, None).await;
    let (get_status, html) = body_text(&router, "/admin/people", Some(&cookie)).await;
    assert_eq!(get_status, StatusCode::OK);
    assert!(html.contains("owner@example.invalid"));

    let (invite_status, invite_html) = post_text(
        &router,
        "/admin/people/invite",
        Some(&cookie),
        "name=App+Role+Invitee&email=approle%40example.invalid",
    )
    .await;
    assert_eq!(invite_status, StatusCode::OK);
    assert!(invite_html.contains("App Role Invitee"));

    let invitee_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM person WHERE email = 'approle@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();

    let (deact_status, deact_html) = post_text(
        &router,
        &format!("/admin/people/{invitee_id}/deactivate"),
        Some(&cookie),
        "confirm=1",
    )
    .await;
    assert_eq!(deact_status, StatusCode::OK);
    assert!(deact_html.contains("Inactive"));

    clear_step_up(&pool, "owner@example.invalid").await;
    let (erase_status, erase_html) = post_text(
        &router,
        &format!("/admin/people/{invitee_id}/erase"),
        Some(&cookie),
        &format!(
            "confirm_email=approle%40example.invalid&reason=App+role+check&code={}",
            owner.code()
        ),
    )
    .await;
    assert_eq!(erase_status, StatusCode::OK);
    assert!(erase_html.contains(r#"role="status""#));
    assert!(!erase_html.contains("approle@example.invalid"));

    // Expired session returns 401 under SET ROLE app.
    sqlx::query("UPDATE session SET expires_at = clock_timestamp() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let (exp_status, _) = body_text(&router, "/admin/people", Some(&cookie)).await;
    assert_eq!(exp_status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn foreign_erasure_post_is_refused_without_writes(pool: PgPool) {
    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&router, &owner, None).await;
    let owner_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM person WHERE email = 'owner@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();

    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company = uuid::Uuid::now_v7();
    let stranger_id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
         VALUES ($1, $2, 'Other Co', 'UTC', 'GBP', 1, 'GB')",
    )
    .bind(other_company)
    .bind(owner_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $3, 'Foreign Staff', 'stranger@example.invalid', 'active')",
    )
    .bind(stranger_id)
    .bind(other_company)
    .bind(owner_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_hold (id, created_by, person_id, held, reason)
         VALUES (gen_random_uuid(), $1, $2, true, 'Foreign hold')",
    )
    .bind(owner_id)
    .bind(stranger_id)
    .execute(&pool)
    .await
    .unwrap();

    clear_step_up(&pool, "owner@example.invalid").await;
    let multi_snapshot = || async {
        sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64, String)>(
            "SELECT (SELECT count(*) FROM session),
                    (SELECT count(*) FROM event),
                    (SELECT count(*) FROM audit_entry),
                    (SELECT count(*) FROM plugin_state WHERE enabled),
                    (SELECT count(*) FROM person),
                    (SELECT count(*) FROM person_erasure),
                    (SELECT count(*) FROM person_hold),
                    (SELECT string_agg(concat_ws('|', id::text, timezone, currency, week_start::text), ',' ORDER BY id) FROM company)",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = multi_snapshot().await;
    let (status, html) = post_text(
        &router,
        &format!("/admin/people/{stranger_id}/erase"),
        Some(&cookie),
        &format!(
            "confirm_email=stranger%40example.invalid&reason=Cross+company+test&code={}",
            owner.code()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(html.contains(r#"role="alert""#));
    assert!(!html.contains("Legal hold"));
    assert!(!html.contains("stranger@example.invalid"));
    assert_eq!(multi_snapshot().await, before);

    let (stranger_email, erased, erasures, step): (String, bool, i64, i64) = sqlx::query_as(
        "SELECT (SELECT email FROM person WHERE id = $1),
                (SELECT anonymized_at IS NOT NULL FROM person WHERE id = $1),
                (SELECT count(*) FROM person_erasure WHERE person_id = $1),
                (SELECT last_totp_step FROM totp WHERE person_id = $2)",
    )
    .bind(stranger_id)
    .bind(owner_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stranger_email, "stranger@example.invalid");
    assert!(!erased);
    assert_eq!(erasures, 0);
    assert_eq!(step, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn enabled_plugin_metadata_drives_shell_navigation_and_role_restrictions(pool: PgPool) {
    use backbone_core::actions::{self, Ctx, people, role_plugins, roles, sessions};

    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let owner_cookie = sign_in(&router, &owner, None).await;

    // Enable my_work and its dependant leads via /api/plugins.
    for plugin in ["my_work", "leads"] {
        let (status, _) = send(
            &router,
            post(
                "/api/plugins",
                Some(&owner_cookie),
                vec![ORIGIN],
                &format!("plugin={plugin}&enabled=true"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    // Authoritative plugin metadata matches the rendered shell menu and landing pages.
    let (api_status, _, api_bytes) = get_bytes(&router, "/api/plugins", Some(&owner_cookie)).await;
    assert_eq!(api_status, StatusCode::OK);
    let api_json: Vec<String> = serde_json::from_slice(&api_bytes).unwrap();
    assert_eq!(api_json, vec!["leads", "my_work"]);

    let (menu_status, menu_html) = body_text(&router, "/menu", Some(&owner_cookie)).await;
    assert_eq!(menu_status, StatusCode::OK);
    assert!(menu_html.contains(r#"href="/app/leads""#));
    assert!(menu_html.contains("Leads"));
    assert!(menu_html.contains(r#"href="/app/my_work""#));
    assert!(menu_html.contains("My work"));

    let (plugin_status, plugin_html) =
        body_text(&router, "/app/my_work", Some(&owner_cookie)).await;
    assert_eq!(plugin_status, StatusCode::OK);
    assert_eq!(plugin_html.matches("<h1").count(), 1);
    assert!(plugin_html.contains(">My work</h1>"));
    assert!(plugin_html.contains("Nothing here yet"));
    assert!(plugin_html.contains(r#"href="/app/my_work" aria-current="page""#));

    // Role restriction removes the plugin from a non-owner user's shell nav and refuses /app/{id}.
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &pool,
        session_hash: &owner_hash,
    };
    let staff_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Staff Member".to_owned(),
            email: "staff@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(staff_id)
        .execute(&pool)
        .await
        .unwrap();
    let role_id = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Operations".to_owned(),
            grid: vec![
                roles::Cell {
                    capability: "my_work.view".to_owned(),
                    level: roles::Level::Own,
                },
                roles::Cell {
                    capability: "leads.view".to_owned(),
                    level: roles::Level::Own,
                },
            ],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: staff_id,
            role: role_id,
            assigned: true,
        },
    )
    .await
    .unwrap();
    actions::run::<role_plugins::SetForRole>(
        &owner_ctx,
        role_plugins::RoleSwitch {
            role_id,
            plugin: "leads".to_owned(),
            available: false,
            acknowledged: true,
        },
    )
    .await
    .unwrap();

    let staff_raw = "11".repeat(32);
    let staff_hash = sessions::digest(&staff_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(staff_id)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let staff_cookie = format!("__Host-session={staff_raw}");

    let (staff_api_status, _, staff_api_bytes) =
        get_bytes(&router, "/api/plugins", Some(&staff_cookie)).await;
    assert_eq!(staff_api_status, StatusCode::OK);
    let staff_plugins: Vec<String> = serde_json::from_slice(&staff_api_bytes).unwrap();
    assert_eq!(staff_plugins, vec!["my_work"]);

    let (staff_menu_status, staff_menu_html) =
        body_text(&router, "/menu", Some(&staff_cookie)).await;
    assert_eq!(staff_menu_status, StatusCode::OK);
    assert!(staff_menu_html.contains(r#"href="/app/my_work""#));
    assert!(!staff_menu_html.contains(r#"href="/app/leads""#));

    let (allowed_status, _) = body_text(&router, "/app/my_work", Some(&staff_cookie)).await;
    assert_eq!(allowed_status, StatusCode::OK);

    let (denied_status, denied_html) = body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(denied_status, StatusCode::FORBIDDEN);
    assert!(denied_html.contains(r#"role="alert""#));
    assert!(denied_html.contains("/sign-out"));
    assert!(denied_html.contains(r#"href="/menu""#));

    // Disabling plugins removes them from navigation and returns 404 on /app/{id}.
    for plugin in ["leads", "my_work"] {
        let (status, _) = send(
            &router,
            post(
                "/api/plugins",
                Some(&owner_cookie),
                vec![ORIGIN],
                &format!("plugin={plugin}&enabled=false"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let (_, menu_after) = body_text(&router, "/menu", Some(&owner_cookie)).await;
    assert!(!menu_after.contains(r#"href="/app/"#));
    let (disabled_status, disabled_html) =
        body_text(&router, "/app/my_work", Some(&owner_cookie)).await;
    assert_eq!(disabled_status, StatusCode::NOT_FOUND);
    assert!(disabled_html.contains(r#"href="/menu""#));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn theme_switch_and_dark_mode_css_persist_safely(pool: PgPool) {
    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&router, &owner, None).await;

    // Theme CSS includes both light and dark tokens and responds to brand accent overrides.
    let (css_status, _, css_bytes) = get_bytes(&router, "/assets/theme.css", Some(&cookie)).await;
    assert_eq!(css_status, StatusCode::OK);
    let css = std::str::from_utf8(&css_bytes).unwrap();
    assert!(css.contains("color-scheme:light;"));
    assert!(css.contains("@media (prefers-color-scheme:dark)"));
    assert!(css.contains(":root[data-theme=\"dark\"]"));

    // Invalid theme values are refused with 400 and set no cookie.
    let (bad_status, bad_headers) = send(
        &router,
        post("/theme", Some(&cookie), vec![ORIGIN], "theme=neon"),
    )
    .await;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST);
    assert!(bad_headers.get(header::SET_COOKIE).is_none());

    // Valid switch sets __Host-theme and rejects external/protocol-relative return paths.
    let (ok_status, ok_headers) = send(
        &router,
        post(
            "/theme",
            Some(&cookie),
            vec![ORIGIN],
            "theme=dark&next=https%3A%2F%2Fevil.invalid",
        ),
    )
    .await;
    assert_eq!(ok_status, StatusCode::SEE_OTHER);
    assert_eq!(ok_headers[header::LOCATION], "/menu");
    let theme_cookie = ok_headers
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(theme_cookie.starts_with("__Host-theme=dark;"));
    assert!(theme_cookie.contains("HttpOnly"));
    assert!(theme_cookie.contains("SameSite=Strict"));

    // Subsequent signed-in render applies data-theme="dark" and offers Light theme toggle.
    let combined_cookie = format!("{cookie}; __Host-theme=dark");
    let (page_status, page_html) =
        body_text(&router, "/settings/region", Some(&combined_cookie)).await;
    assert_eq!(page_status, StatusCode::OK);
    assert!(page_html.contains(r#"data-theme="dark""#));
    assert!(page_html.contains("Light theme"));

    // Safe relative return path is honoured when switching back to light.
    let (light_status, light_headers) = send(
        &router,
        post(
            "/theme",
            Some(&combined_cookie),
            vec![ORIGIN],
            "theme=light&next=%2Fsettings%2Fregion",
        ),
    )
    .await;
    assert_eq!(light_status, StatusCode::SEE_OTHER);
    assert_eq!(light_headers[header::LOCATION], "/settings/region");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn simple_view_rewords_settings_for_the_owner_only(pool: PgPool) {
    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&router, &owner, None).await;
    let simple = format!("{cookie}; __Host-simple=on");

    // Off: the full menu in normal words, with the switch.
    let (_, full) = body_text(&router, "/menu", Some(&cookie)).await;
    assert!(full.contains(r#"aria-checked="false""#) && full.contains("Roles and permissions"));
    assert!(!full.contains("Your people"));

    // The switch sets and clears its cookie; another value or another site changes nothing.
    let form = |body: &'static str| post("/simple", Some(&cookie), vec![ORIGIN], body);
    let (status, headers) = send(&router, form("simple=on")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/menu");
    let set = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(set.starts_with("__Host-simple=on; Secure; HttpOnly; SameSite=Strict;"));
    let (_, headers) = send(&router, form("simple=off")).await;
    assert!(
        headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    let (status, headers) = send(&router, form("simple=maybe")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(headers.get(header::SET_COOKIE).is_none());
    let foreign = post(
        "/simple",
        Some(&cookie),
        vec!["https://evil.invalid"],
        "simple=on",
    );
    assert_eq!(send(&router, foreign).await.0, StatusCode::FORBIDDEN);

    // On: icon cards without the switched-off tools, and settings pages in short words. The
    // warning that erasure is final stays.
    let (_, home) = body_text(&router, "/menu", Some(&simple)).await;
    assert!(home.contains(r#"aria-checked="true""#) && home.contains("Your people"));
    assert!(home.contains(r#"href="/admin/gdpr/retention""#));
    assert!(!home.contains("/app/payroll/pay"));
    let (_, roles) = body_text(&router, "/admin/roles", Some(&simple)).await;
    assert!(roles.contains("Make a job type") && !roles.contains("Permission grid"));
    let (_, privacy) = body_text(&router, "/admin/gdpr", Some(&simple)).await;
    assert!(privacy.contains("You cannot undo this."));

    // Someone who is not the owner cannot switch it on, and the cookie alone does nothing.
    sqlx::query("DELETE FROM person_role")
        .execute(&pool)
        .await
        .unwrap();
    let (status, headers) = send(&router, form("simple=on")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(headers.get(header::SET_COOKIE).is_none());
    let (status, menu) = body_text(&router, "/menu", Some(&simple)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!menu.contains("Your people") && !menu.contains("/simple"));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn activity_route_renders_m2_sentences_paginates_and_enforces_owner_and_company_scope(
    pool: PgPool,
) {
    use backbone_core::actions::{
        self, Ctx, erase, people, plugins, reset, role_plugins, roles, sessions, view_as,
    };

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);

    // Anonymous requests are refused with 401.
    let (anon_status, _) = body_text(&router, "/admin/activity", None).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);

    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    // Enable leads dependencies so plugin toggle and role restriction succeed.
    actions::run::<plugins::Toggle>(
        &owner_ctx,
        plugins::Switch {
            plugin: "my_work".to_owned(),
            enabled: true,
        },
    )
    .await
    .unwrap();
    actions::run::<plugins::Toggle>(
        &owner_ctx,
        plugins::Switch {
            plugin: "leads".to_owned(),
            enabled: true,
        },
    )
    .await
    .unwrap();

    // Non-owner with every admin.* capability is still refused with 403 and writes no audit row.
    let admin_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Admin Manager".to_owned(),
            grid: vec![
                roles::Cell {
                    capability: "admin.people".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "admin.roles".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "admin.settings".to_owned(),
                    level: roles::Level::All,
                },
            ],
        },
    )
    .await
    .unwrap();
    let invited_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Asha Rao".to_owned(),
            email: "asha@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(invited_id)
        .execute(&pool)
        .await
        .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: invited_id,
            role: admin_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let staff_raw = "22".repeat(32);
    let staff_hash = sessions::digest(&staff_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(invited_id)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let staff_cookie = format!("__Host-session={staff_raw}");

    let audits_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (denied_status, denied_html) =
        body_text(&router, "/admin/activity", Some(&staff_cookie)).await;
    assert_eq!(denied_status, StatusCode::FORBIDDEN);
    assert!(denied_html.contains(r#"role="alert""#));
    let (denied_bad_query, _) =
        body_text(&router, "/admin/activity?before=bad", Some(&staff_cookie)).await;
    assert_eq!(denied_bad_query, StatusCode::FORBIDDEN);

    // Complete remaining M2 workflow events: plugin role restriction, view-as, hold, deactivate, erase, system reset.
    actions::run::<role_plugins::SetForRole>(
        &owner_ctx,
        role_plugins::RoleSwitch {
            role_id: admin_role,
            plugin: "leads".to_owned(),
            available: false,
            acknowledged: true,
        },
    )
    .await
    .unwrap();
    view_as::preview(&owner_ctx, invited_id).await.unwrap();
    erase::set_hold(
        &owner_ctx,
        erase::HoldInput {
            target: invited_id,
            hold: true,
            reason: "HOLD_REASON_SENTINEL".to_owned(),
        },
    )
    .await
    .unwrap();
    erase::set_hold(
        &owner_ctx,
        erase::HoldInput {
            target: invited_id,
            hold: false,
            reason: "RELEASE_REASON_SENTINEL".to_owned(),
        },
    )
    .await
    .unwrap();
    actions::run::<actions::Deactivate>(&owner_ctx, invited_id)
        .await
        .unwrap();
    clear_step_up(&pool, "owner@example.invalid").await;
    erase::erase(
        &owner_ctx,
        &KEY,
        erase::EraseInput::new(
            invited_id,
            "asha@example.invalid".to_owned(),
            "ERASURE_REASON_SENTINEL".to_owned(),
        ),
        &owner.code(),
    )
    .await
    .unwrap();

    // Also include a system-actor entry targeting the owner.
    let reset_key = [7u8; 32];
    reset::request(&app_pool, &reset_key, "owner@example.invalid")
        .await
        .unwrap();

    let audits_before_owner_read: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(audits_before_owner_read > audits_before);

    let (status, html) = body_text(&router, "/admin/activity", Some(&owner_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(html.matches("<h1").count(), 1);
    assert!(html.contains(">Activity log</h1>"));
    assert!(html.contains(r#"href="/admin/activity" aria-current="page""#));
    assert!(html.contains("<ol"));

    for expected_phrase in [
        "invited staff member",
        "saved role",
        "updated role membership for staff member",
        "updated feature access for role",
        "previewed access as staff member",
        "changed feature switch",
        "updated the legal hold status for staff member",
        "deactivated staff member",
        "erased personal data for staff member",
        "System queued a password reset for staff member",
        &invited_id.to_string(),
        &admin_role.to_string(),
    ] {
        assert!(
            html.contains(expected_phrase),
            "activity page missing expected phrase {expected_phrase}"
        );
    }

    // Never expose raw action names, JSON, secrets, or personal values.
    for forbidden in [
        "core.person_invite",
        "core.role_assign",
        "core.plugin_role_set",
        "core.view_as",
        "Asha Rao",
        "asha@example.invalid",
        "HOLD_REASON_SENTINEL",
        "RELEASE_REASON_SENTINEL",
        "ERASURE_REASON_SENTINEL",
    ] {
        assert!(
            !html.contains(forbidden),
            "activity page leaked forbidden string {forbidden}"
        );
    }

    // Reading the activity page wrote zero audit entries.
    let audits_after_owner_read: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audits_after_owner_read, audits_before_owner_read);

    // Keyset pagination works via ?limit and ?before cursor links.
    let (page1_status, page1_html) =
        body_text(&router, "/admin/activity?limit=5", Some(&owner_cookie)).await;
    assert_eq!(page1_status, StatusCode::OK);
    let cursor_marker = "/admin/activity?before=";
    let cursor_start = page1_html
        .find(cursor_marker)
        .expect("page 1 should have an Older entries cursor link")
        + cursor_marker.len();
    let cursor = &page1_html[cursor_start..cursor_start + 36];
    let (page2_status, page2_html) = body_text(
        &router,
        &format!("/admin/activity?before={cursor}&limit=5"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(page2_status, StatusCode::OK);
    assert!(page2_html.contains("Back to latest"));

    // Invalid query returns 400 and nonexistent cursor returns 404.
    let (bad_status, bad_html) = body_text(
        &router,
        "/admin/activity?before=not-a-uuid",
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST);
    assert!(bad_html.contains(r#"role="alert""#));

    let missing_cursor = uuid::Uuid::now_v7();
    let (missing_status, missing_html) = body_text(
        &router,
        &format!("/admin/activity?before={missing_cursor}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(missing_status, StatusCode::NOT_FOUND);
    assert!(missing_html.contains(r#"role="alert""#));

    // Foreign company's audit row cursor is refused with 404.
    sqlx::raw_sql("DROP INDEX IF EXISTS company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company = uuid::Uuid::now_v7();
    let other_person = uuid::Uuid::now_v7();
    let owner_role_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM role WHERE superadmin LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
         VALUES ($1, $2, 'Foreign Co', 'UTC', 'GBP', 1, 'GB')",
    )
    .bind(other_company)
    .bind(other_person)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $1, 'Foreign Owner', 'foreign@example.invalid', 'active')",
    )
    .bind(other_person)
    .bind(other_company)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES ($1, $2, $2, $3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(other_person)
    .bind(owner_role_id)
    .execute(&pool)
    .await
    .unwrap();
    let other_raw = "33".repeat(32);
    let other_hash = sessions::digest(&other_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(other_person)
    .bind(&other_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let other_ctx = Ctx {
        pool: &app_pool,
        session_hash: &other_hash,
    };
    actions::run::<actions::brand::Update>(
        &other_ctx,
        actions::brand::BrandUpdate {
            display_name: "Foreign Co".to_owned(),
            accent_colour: "#005b50".to_owned(),
            logo: actions::brand::LogoUpdate::Keep,
        },
    )
    .await
    .unwrap();
    let foreign_audit_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM audit_entry WHERE actor = $1")
            .bind(other_person)
            .fetch_one(&pool)
            .await
            .unwrap();
    let (foreign_status, _) = body_text(
        &router,
        &format!("/admin/activity?before={foreign_audit_id}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(foreign_status, StatusCode::NOT_FOUND);

    // Expired owner session returns 401.
    sqlx::query("UPDATE session SET expires_at = clock_timestamp() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let (expired_status, _) = body_text(&router, "/admin/activity", Some(&owner_cookie)).await;
    assert_eq!(expired_status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn admin_plugins_screen_enforces_scope_warns_cancels_confirms_and_updates_effective_access(
    pool: PgPool,
) {
    use backbone_core::actions::{self, Ctx, people, plugins, roles, sessions, view_as};

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);
    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    // Fresh install with only the owner role renders the empty state without errors.
    let (empty_status, empty_html) =
        body_text(&router, "/admin/plugins", Some(&owner_cookie)).await;
    assert_eq!(empty_status, StatusCode::OK);
    assert_eq!(empty_html.matches("<h1").count(), 1);
    assert!(empty_html.contains("No staff roles yet"));
    assert!(empty_html.contains(r#"href="/admin/plugins" aria-current="page""#));

    // Enable my_work and leads at the company level.
    for plugin in ["my_work", "leads"] {
        actions::run::<plugins::Toggle>(
            &owner_ctx,
            plugins::Switch {
                plugin: plugin.to_owned(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    }

    // Create a local role and an active staff member with admin.* (non-owner) and plugin access.
    let ops_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Operations".to_owned(),
            grid: vec![
                roles::Cell {
                    capability: "admin.people".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "admin.roles".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "admin.settings".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "my_work.view".to_owned(),
                    level: roles::Level::Own,
                },
                roles::Cell {
                    capability: "leads.view".to_owned(),
                    level: roles::Level::Own,
                },
            ],
        },
    )
    .await
    .unwrap();
    let staff_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Staff Member".to_owned(),
            email: "staff-plugins@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(staff_id)
        .execute(&pool)
        .await
        .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: staff_id,
            role: ops_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let staff_raw = "44".repeat(32);
    let staff_hash = sessions::digest(&staff_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(staff_id)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let staff_cookie = format!("__Host-session={staff_raw}");

    // Set up a second company with its own role and member to verify isolation.
    sqlx::raw_sql("DROP INDEX IF EXISTS company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let foreign_company = uuid::Uuid::now_v7();
    let foreign_owner = uuid::Uuid::now_v7();
    let foreign_staff = uuid::Uuid::now_v7();
    let owner_role_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM role WHERE superadmin LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
         VALUES ($1, $2, 'Foreign Co', 'UTC', 'GBP', 1, 'GB')",
    )
    .bind(foreign_company)
    .bind(foreign_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $1, 'Foreign Owner', 'foreign-plugins@example.invalid', 'active'),
                ($3, $2, $1, 'Foreign Staff', 'foreign-staff-plugins@example.invalid', 'active')",
    )
    .bind(foreign_owner)
    .bind(foreign_company)
    .bind(foreign_staff)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $1, $2)",
    )
    .bind(foreign_owner)
    .bind(owner_role_id)
    .execute(&pool)
    .await
    .unwrap();
    let foreign_raw = "55".repeat(32);
    let foreign_hash = sessions::digest(&foreign_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(foreign_owner)
    .bind(&foreign_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let foreign_ctx = Ctx {
        pool: &app_pool,
        session_hash: &foreign_hash,
    };
    let foreign_role = actions::run::<roles::Save>(
        &foreign_ctx,
        roles::RoleInput {
            id: None,
            name: "Foreign Hidden Role".to_owned(),
            grid: vec![],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &foreign_ctx,
        roles::AssignInput {
            person: foreign_staff,
            role: foreign_role,
            assigned: true,
        },
    )
    .await
    .unwrap();

    let multi_snapshot = || async {
        sqlx::query_as::<_, (i64, i64, i64, i64, i64, String)>(
            "SELECT (SELECT count(*) FROM session),
                    (SELECT count(*) FROM event),
                    (SELECT count(*) FROM audit_entry),
                    (SELECT count(*) FROM plugin_state WHERE enabled),
                    (SELECT count(*) FROM role_deny),
                    (SELECT string_agg(concat_ws('|', id::text, timezone, currency, week_start::text), ',' ORDER BY id) FROM company)",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    // Non-owner with admin.* capabilities is refused with 403 on GET and POST without writes.
    let before_non_owner = multi_snapshot().await;
    let (staff_get_status, staff_get_html) =
        body_text(&router, "/admin/plugins", Some(&staff_cookie)).await;
    assert_eq!(staff_get_status, StatusCode::FORBIDDEN);
    assert!(staff_get_html.contains(r#"role="alert""#));
    let (staff_post_status, _) = send(
        &router,
        post(
            "/admin/plugins",
            Some(&staff_cookie),
            vec![ORIGIN],
            &format!("role_id={ops_role}&plugin=leads&available=false&acknowledged=false"),
        ),
    )
    .await;
    assert_eq!(staff_post_status, StatusCode::FORBIDDEN);
    assert_eq!(multi_snapshot().await, before_non_owner);

    // Owner sees only same-company roles and counts; foreign role names/counts/IDs are hidden and refused.
    let (list_status, list_html) = body_text(
        &router,
        &format!("/admin/plugins?role={ops_role}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(list_status, StatusCode::OK);
    assert!(list_html.contains("Operations (1 staff)"));
    assert!(!list_html.contains("Foreign Hidden Role"));
    assert!(!list_html.contains(&foreign_role.to_string()));
    assert!(list_html.contains("Restrict My work"));
    assert!(list_html.contains("Restrict Leads"));

    let (foreign_get_status, foreign_get_html) = body_text(
        &router,
        &format!("/admin/plugins?role={foreign_role}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(foreign_get_status, StatusCode::NOT_FOUND);
    assert!(!foreign_get_html.contains("Foreign Hidden Role"));

    let before_foreign_post = multi_snapshot().await;
    let (foreign_post_status, _) = send(
        &router,
        post(
            "/admin/plugins",
            Some(&owner_cookie),
            vec![ORIGIN],
            &format!("role_id={foreign_role}&plugin=leads&available=false&acknowledged=true"),
        ),
    )
    .await;
    assert_eq!(foreign_post_status, StatusCode::NOT_FOUND);
    assert_eq!(multi_snapshot().await, before_foreign_post);

    // Owner role and bad queries/inputs are refused without writes.
    let (owner_role_get, _) = body_text(
        &router,
        &format!("/admin/plugins?role={owner_role_id}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(owner_role_get, StatusCode::BAD_REQUEST);
    let (bad_query_status, _) =
        body_text(&router, "/admin/plugins?role=bad", Some(&owner_cookie)).await;
    assert_eq!(bad_query_status, StatusCode::BAD_REQUEST);
    let (bad_post_status, _) = send(
        &router,
        post(
            "/admin/plugins",
            Some(&owner_cookie),
            vec![ORIGIN],
            &format!("role_id={ops_role}&plugin=core&available=false&acknowledged=false"),
        ),
    )
    .await;
    assert_eq!(bad_post_status, StatusCode::BAD_REQUEST);
    assert_eq!(multi_snapshot().await, before_foreign_post);

    // 1. Dependency warning on restricting my_work while leads is live and allowed.
    let post_text = |path: &str, cookie: &str, body: &str| {
        let router = router.clone();
        let path = path.to_owned();
        let cookie = cookie.to_owned();
        let body = body.to_owned();
        async move {
            let request = Request::post(path)
                .header(header::ACCEPT, "text/html")
                .header(header::COOKIE, cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
                .await
                .unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };
    let before_preview = multi_snapshot().await;
    let (warn_status, warn_html) = post_text(
        "/admin/plugins",
        &owner_cookie,
        &format!("role_id={ops_role}&plugin=my_work&available=false&acknowledged=false"),
    )
    .await;
    assert_eq!(warn_status, StatusCode::OK);
    assert!(warn_html.contains("Dependency warning"));
    assert!(warn_html.contains("Leads"));
    assert!(warn_html.contains("Confirm change"));
    assert!(warn_html.contains(&format!(r#"href="/admin/plugins?role={ops_role}""#)));
    assert!(warn_html.contains(r#"name="acknowledged" value="true""#));
    // Preview wrote zero denies, events, or audits.
    assert_eq!(multi_snapshot().await, before_preview);

    // 2. Cancel returns to the role view with state unchanged and staff access intact.
    let (cancel_status, cancel_html) = body_text(
        &router,
        &format!("/admin/plugins?role={ops_role}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(cancel_status, StatusCode::OK);
    assert!(!cancel_html.contains("Dependency warning"));
    assert_eq!(multi_snapshot().await, before_preview);
    let (staff_my_work_before, _) = body_text(&router, "/app/my_work", Some(&staff_cookie)).await;
    assert_eq!(staff_my_work_before, StatusCode::OK);

    // 3. Confirming the dependency warning saves the restriction, audits once, and removes server access.
    let (confirm_status, confirm_html) = post_text(
        "/admin/plugins",
        &owner_cookie,
        &format!("role_id={ops_role}&plugin=my_work&available=false&acknowledged=true"),
    )
    .await;
    assert_eq!(confirm_status, StatusCode::OK);
    assert!(confirm_html.contains("Feature restricted for this role."));
    assert!(confirm_html.contains("Allow My work"));

    let preview_after_restrict = view_as::preview(&owner_ctx, staff_id).await.unwrap();
    assert!(
        !preview_after_restrict
            .plugins
            .iter()
            .find(|p| p.plugin == "my_work")
            .unwrap()
            .available
    );
    let (staff_my_work_after, _) = body_text(&router, "/app/my_work", Some(&staff_cookie)).await;
    assert_eq!(staff_my_work_after, StatusCode::FORBIDDEN);
    let (owner_my_work, _) = body_text(&router, "/app/my_work", Some(&owner_cookie)).await;
    assert_eq!(owner_my_work, StatusCode::OK);
    let (_, _, staff_api_bytes) = get_bytes(&router, "/api/plugins", Some(&staff_cookie)).await;
    let staff_api: Vec<String> = serde_json::from_slice(&staff_api_bytes).unwrap();
    assert_eq!(staff_api, vec!["leads"]);

    // 4. Restricting leads (no dependents) saves immediately without a dependency warning.
    let (leads_off_status, leads_off_html) = post_text(
        "/admin/plugins",
        &owner_cookie,
        &format!("role_id={ops_role}&plugin=leads&available=false&acknowledged=false"),
    )
    .await;
    assert_eq!(leads_off_status, StatusCode::OK);
    assert!(!leads_off_html.contains("Dependency warning"));
    assert!(leads_off_html.contains("Allow Leads"));
    let (staff_leads_off, _) = body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(staff_leads_off, StatusCode::FORBIDDEN);

    // 5. Restoring leads while my_work is restricted previews the prerequisite warning.
    let before_restore_warn = multi_snapshot().await;
    let (restore_warn_status, restore_warn_html) = post_text(
        "/admin/plugins",
        &owner_cookie,
        &format!("role_id={ops_role}&plugin=leads&available=true&acknowledged=false"),
    )
    .await;
    assert_eq!(restore_warn_status, StatusCode::OK);
    assert!(restore_warn_html.contains("Dependency warning"));
    assert!(restore_warn_html.contains("My work"));
    assert_eq!(multi_snapshot().await, before_restore_warn);

    // 6. Restoring my_work then leads restores effective access for the staff member.
    for plugin in ["my_work", "leads"] {
        let (ok_status, _) = send(
            &router,
            post(
                "/admin/plugins",
                Some(&owner_cookie),
                vec![ORIGIN],
                &format!("role_id={ops_role}&plugin={plugin}&available=true&acknowledged=false"),
            ),
        )
        .await;
        assert_eq!(ok_status, StatusCode::OK);
    }
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action = 'core.plugin_role_set' AND subject = $1",
    )
    .bind(ops_role)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_count, 4);
    let preview_restored = view_as::preview(&owner_ctx, staff_id).await.unwrap();
    assert!(
        preview_restored
            .plugins
            .iter()
            .find(|p| p.plugin == "my_work")
            .unwrap()
            .available
    );
    assert!(
        preview_restored
            .plugins
            .iter()
            .find(|p| p.plugin == "leads")
            .unwrap()
            .available
    );
    let (staff_leads_on, _) = body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(staff_leads_on, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn roles_routes_manage_cards_grid_assignment_effective_access_and_isolate_companies(
    pool: PgPool,
) {
    use backbone_core::actions::{self, Ctx, people, plugins, roles, sessions};

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);

    // Anonymous requests are refused with 401.
    let (anon_status, _) = body_text(&router, "/admin/roles", None).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);

    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    let send_post = |path: &str, cookie: &str, body: &str| {
        let router = router.clone();
        let path = path.to_owned();
        let cookie = cookie.to_owned();
        let body = body.to_owned();
        async move {
            let request = Request::post(path)
                .header(header::ACCEPT, "text/html")
                .header(header::COOKIE, cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
                .await
                .unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };

    // Missing Origin is refused with 403.
    let (no_origin_save, _) = send(
        &router,
        post(
            "/admin/roles/save",
            Some(&owner_cookie),
            vec![],
            "name=Nope",
        ),
    )
    .await;
    assert_eq!(no_origin_save, StatusCode::FORBIDDEN);
    let (no_origin_assign, _) = send(
        &router,
        post(
            "/admin/roles/assign",
            Some(&owner_cookie),
            vec![],
            "person=x&role=y&assigned=true",
        ),
    )
    .await;
    assert_eq!(no_origin_assign, StatusCode::FORBIDDEN);

    // Enable my_work and leads so effective plugin access can be tested via HTTP.
    for plugin in ["my_work", "leads"] {
        actions::run::<plugins::Toggle>(
            &owner_ctx,
            plugins::Switch {
                plugin: plugin.to_owned(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    }

    // Invite an invited person (stays invited) and create an active staff member Bo with a session.
    let invited_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Asha Rao".to_owned(),
            email: "asha@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    let staff_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Bo Patel".to_owned(),
            email: "bo@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(staff_id)
        .execute(&pool)
        .await
        .unwrap();
    let staff_raw = "33".repeat(32);
    let staff_hash = sessions::digest(&staff_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(staff_id)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let staff_cookie = format!("__Host-session={staff_raw}");

    // Unauthorized Bo gets 403 on GET/POST and leaves DB untouched.
    let snapshot = || async {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM role),
                    (SELECT count(*) FROM role_grant),
                    (SELECT count(*) FROM role_deny),
                    (SELECT count(*) FROM person_role)",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before_unauth = snapshot().await;
    let (bo_get, _) = body_text(&router, "/admin/roles", Some(&staff_cookie)).await;
    assert_eq!(bo_get, StatusCode::FORBIDDEN);
    let (bo_save, _) = send_post(
        "/admin/roles/save",
        &staff_cookie,
        "role_id=&name=Hack&perm%3Aadmin.roles=all",
    )
    .await;
    assert_eq!(bo_save, StatusCode::FORBIDDEN);
    assert_eq!(snapshot().await, before_unauth);

    // Team-scope admin.roles role still gets 403 on GET/POST.
    let team_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Team Only".to_owned(),
            grid: vec![roles::Cell {
                capability: "admin.roles".to_owned(),
                level: roles::Level::Team,
            }],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: staff_id,
            role: team_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let (team_get, _) = body_text(&router, "/admin/roles", Some(&staff_cookie)).await;
    assert_eq!(team_get, StatusCode::FORBIDDEN);
    let (team_assign, _) = send_post(
        "/admin/roles/assign",
        &staff_cookie,
        &format!("person={invited_id}&role={team_role}&assigned=true"),
    )
    .await;
    assert_eq!(team_assign, StatusCode::FORBIDDEN);

    // Owner creates Coordinator role card via POST /admin/roles/save.
    let (create_status, create_html) = send_post(
        "/admin/roles/save",
        &owner_cookie,
        "role_id=&name=Coordinator&perm%3Amy_work.view=all&perm%3Aleads.view=own&perm%3Aleads.edit=unset",
    )
    .await;
    assert_eq!(create_status, StatusCode::OK);
    assert!(create_html.contains("Role saved."));
    assert!(create_html.contains("Coordinator"));
    assert!(create_html.contains("Open My work: All"));
    assert!(create_html.contains("View leads: Own"));
    let coord_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM role WHERE name = 'Coordinator'")
        .fetch_one(&pool)
        .await
        .unwrap();

    // GET /admin/roles?role={coord_id} loads the grid for editing.
    let (edit_get_status, edit_get_html) = body_text(
        &router,
        &format!("/admin/roles?role={coord_id}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(edit_get_status, StatusCode::OK);
    assert!(edit_get_html.contains("Edit role: Coordinator"));
    assert!(edit_get_html.contains(r#"value="all" selected"#));
    assert!(edit_get_html.contains(r#"value="own" selected"#));

    // Edit Coordinator grid: refuse leads.view (Off), grant admin.people (All).
    let (update_status, update_html) = send_post(
        "/admin/roles/save",
        &owner_cookie,
        &format!(
            "role_id={coord_id}&name=Coordinator&perm%3Amy_work.view=all&perm%3Aleads.view=off&perm%3Aadmin.people=all"
        ),
    )
    .await;
    assert_eq!(update_status, StatusCode::OK);
    assert!(update_html.contains("View leads: Off (blocked)"));
    assert!(update_html.contains("Manage staff accounts: All"));

    // Assign Coordinator to invited Asha Rao and check repeat conflict.
    let (assign_invited_status, assign_invited_html) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={invited_id}&role={coord_id}&assigned=true"),
    )
    .await;
    assert_eq!(assign_invited_status, StatusCode::OK);
    assert!(assign_invited_html.contains("Role assignment updated."));
    assert!(assign_invited_html.contains("Asha Rao (Invited)"));
    let (conflict_status, conflict_html) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={invited_id}&role={coord_id}&assigned=true"),
    )
    .await;
    assert_eq!(conflict_status, StatusCode::CONFLICT);
    assert!(conflict_html.contains("already has that role state"));

    // Effective access follows persisted role changes for Bo.
    let (bo_people_before, _) = body_text(&router, "/admin/people", Some(&staff_cookie)).await;
    assert_eq!(bo_people_before, StatusCode::FORBIDDEN);

    let (assign_bo_status, _) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={staff_id}&role={coord_id}&assigned=true"),
    )
    .await;
    assert_eq!(assign_bo_status, StatusCode::OK);
    let (bo_people_after, _) = body_text(&router, "/admin/people", Some(&staff_cookie)).await;
    assert_eq!(bo_people_after, StatusCode::OK);
    let (_, _, bo_plugins_bytes) = get_bytes(&router, "/api/plugins", Some(&staff_cookie)).await;
    let bo_plugins: Vec<String> = serde_json::from_slice(&bo_plugins_bytes).unwrap();
    assert_eq!(bo_plugins, vec!["my_work"]);

    let (unassign_bo_status, _) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={staff_id}&role={coord_id}&assigned=false"),
    )
    .await;
    assert_eq!(unassign_bo_status, StatusCode::OK);
    let (bo_people_revoked, _) = body_text(&router, "/admin/people", Some(&staff_cookie)).await;
    assert_eq!(bo_people_revoked, StatusCode::FORBIDDEN);

    // Owner role protection and invalid capability checks refuse without changing DB.
    let owner_role_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM role WHERE superadmin LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    let before_refusals = snapshot().await;
    let (edit_owner_status, _) = send_post(
        "/admin/roles/save",
        &owner_cookie,
        &format!("role_id={owner_role_id}&name=Owned"),
    )
    .await;
    assert_eq!(edit_owner_status, StatusCode::FORBIDDEN);
    let (assign_owner_status, _) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={staff_id}&role={owner_role_id}&assigned=true"),
    )
    .await;
    assert_eq!(assign_owner_status, StatusCode::FORBIDDEN);
    let (bad_cap_status, _) = send_post(
        "/admin/roles/save",
        &owner_cookie,
        "role_id=&name=Escalated&perm%3Asuperadmin=all",
    )
    .await;
    assert_eq!(bad_cap_status, StatusCode::BAD_REQUEST);
    assert_eq!(snapshot().await, before_refusals);

    // Cross-company isolation on GET and POST /admin/roles*.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let foreign_company = uuid::Uuid::now_v7();
    let foreign_owner = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
         VALUES ($1, $2, 'Foreign Co', 'UTC', 'GBP', 1, 'GB')",
    )
    .bind(foreign_company)
    .bind(foreign_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $1, 'Foreign Owner', 'foreign-owner@example.invalid', 'active')",
    )
    .bind(foreign_owner)
    .bind(foreign_company)
    .execute(&pool)
    .await
    .unwrap();
    let foreign_role: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO role (id, created_by, name, superadmin)
         VALUES (gen_random_uuid(), $1, 'Foreign Secret', false) RETURNING id",
    )
    .bind(foreign_owner)
    .fetch_one(&pool)
    .await
    .unwrap();

    let (page_status, page_html) = body_text(&router, "/admin/roles", Some(&owner_cookie)).await;
    assert_eq!(page_status, StatusCode::OK);
    assert!(!page_html.contains("Foreign Secret"));
    assert!(!page_html.contains("Foreign Owner"));
    let (foreign_get_status, _) = body_text(
        &router,
        &format!("/admin/roles?role={foreign_role}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(foreign_get_status, StatusCode::NOT_FOUND);
    let (foreign_save_status, _) = send_post(
        "/admin/roles/save",
        &owner_cookie,
        &format!("role_id={foreign_role}&name=Stolen"),
    )
    .await;
    assert_eq!(foreign_save_status, StatusCode::NOT_FOUND);
    let (foreign_assign_role_status, _) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={staff_id}&role={foreign_role}&assigned=true"),
    )
    .await;
    assert_eq!(foreign_assign_role_status, StatusCode::NOT_FOUND);
    let (foreign_assign_person_status, _) = send_post(
        "/admin/roles/assign",
        &owner_cookie,
        &format!("person={foreign_owner}&role={coord_id}&assigned=true"),
    )
    .await;
    assert_eq!(foreign_assign_person_status, StatusCode::NOT_FOUND);

    let foreign_role_name: String = sqlx::query_scalar("SELECT name FROM role WHERE id = $1")
        .bind(foreign_role)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(foreign_role_name, "Foreign Secret");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn owner_plugin_restriction_is_preserved_across_roles_ui_edits_and_restores_grant(
    pool: PgPool,
) {
    use backbone_core::actions::{self, Ctx, people, plugins, roles, sessions};

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);
    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    for plugin in ["my_work", "leads"] {
        actions::run::<plugins::Toggle>(
            &owner_ctx,
            plugins::Switch {
                plugin: plugin.to_owned(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    }

    let send_post = |path: &str, cookie: &str, body: &str| {
        let router = router.clone();
        let path = path.to_owned();
        let cookie = cookie.to_owned();
        let body = body.to_owned();
        async move {
            let request = Request::post(path)
                .header(header::ACCEPT, "text/html")
                .header(header::COOKIE, cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
                .await
                .unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };

    // Delegated role admin (non-owner) with admin.roles=all and staff member holding Sales Rep.
    let delegated_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Delegated Admin".to_owned(),
            email: "delegated@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    let staff_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Sales Staff".to_owned(),
            email: "sales-staff@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id IN ($1, $2)")
        .bind(delegated_id)
        .bind(staff_id)
        .execute(&pool)
        .await
        .unwrap();

    let delegated_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Role Admin".to_owned(),
            grid: vec![roles::Cell {
                capability: "admin.roles".to_owned(),
                level: roles::Level::All,
            }],
        },
    )
    .await
    .unwrap();
    let sales_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Sales Rep".to_owned(),
            grid: vec![
                roles::Cell {
                    capability: "my_work.view".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "leads.view".to_owned(),
                    level: roles::Level::Own,
                },
            ],
        },
    )
    .await
    .unwrap();
    for (person, role) in [(delegated_id, delegated_role), (staff_id, sales_role)] {
        actions::run::<roles::Assign>(
            &owner_ctx,
            roles::AssignInput {
                person,
                role,
                assigned: true,
            },
        )
        .await
        .unwrap();
    }

    let make_cookie = |person: uuid::Uuid, byte: &str| {
        let pool = pool.clone();
        let raw = byte.repeat(32);
        async move {
            let hash = sessions::digest(&raw).unwrap();
            sqlx::query(
                "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
                 VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
            )
            .bind(uuid::Uuid::now_v7())
            .bind(person)
            .bind(&hash[..])
            .execute(&pool)
            .await
            .unwrap();
            format!("__Host-session={raw}")
        }
    };
    let delegated_cookie = make_cookie(delegated_id, "44").await;
    let staff_cookie = make_cookie(staff_id, "55").await;

    let (before_leads, _) = body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(before_leads, StatusCode::OK);

    // 1. Owner restricts Leads on Sales Rep via /admin/plugins.
    let (restrict_status, _) = send_post(
        "/admin/plugins",
        &owner_cookie,
        &format!("role_id={sales_role}&plugin=leads&available=false&acknowledged=true"),
    )
    .await;
    assert_eq!(restrict_status, StatusCode::OK);
    let (after_restrict_leads, _) = body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(after_restrict_leads, StatusCode::FORBIDDEN);

    // 2. /admin/roles?role={sales_role} shows leads.view truthfully as Off (owner switch), locked, with Plugins link.
    let (edit_get_status, edit_get_html) = body_text(
        &router,
        &format!("/admin/roles?role={sales_role}"),
        Some(&delegated_cookie),
    )
    .await;
    assert_eq!(edit_get_status, StatusCode::OK);
    assert!(edit_get_html.contains("View leads: Off (owner switch)"));
    assert!(!edit_get_html.contains("View leads: Own"));
    assert!(edit_get_html.contains(r#"id="locked-leads.view" disabled"#));
    assert!(edit_get_html.contains(&format!("/admin/plugins?role={sales_role}")));

    // 3. Stale form / delegated admin bypass attempt (perm:leads.view=own or all) is refused 403 with truthful refresh.
    for level in ["own", "all"] {
        let (bypass_status, bypass_html) = send_post(
            "/admin/roles/save",
            &delegated_cookie,
            &format!(
                "role_id={sales_role}&name=Bypass&perm%3Amy_work.view=all&perm%3Aleads.view={level}"
            ),
        )
        .await;
        assert_eq!(bypass_status, StatusCode::FORBIDDEN);
        assert!(bypass_html.contains("restricted by the company owner"));
        assert!(bypass_html.contains(&format!("/admin/plugins?role={sales_role}")));
    }
    let (still_denied_after_bypass, _) =
        body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(still_denied_after_bypass, StatusCode::FORBIDDEN);

    // 4. Delegated admin renames Sales Rep (omitting disabled perm:leads.view): rename succeeds and restriction stays.
    let (rename_status, rename_html) = send_post(
        "/admin/roles/save",
        &delegated_cookie,
        &format!("role_id={sales_role}&name=Field+Sales+Rep&perm%3Amy_work.view=all"),
    )
    .await;
    assert_eq!(rename_status, StatusCode::OK);
    assert!(rename_html.contains("Field Sales Rep"));
    assert!(rename_html.contains("View leads: Off (owner switch)"));
    let (still_denied_after_rename, _) =
        body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(still_denied_after_rename, StatusCode::FORBIDDEN);

    // 5. Owner restores Leads via /admin/plugins; original Own grant is effective and visible again.
    let (restore_status, _) = send_post(
        "/admin/plugins",
        &owner_cookie,
        &format!("role_id={sales_role}&plugin=leads&available=true&acknowledged=false"),
    )
    .await;
    assert_eq!(restore_status, StatusCode::OK);
    let (restored_leads, _) = body_text(&router, "/app/leads", Some(&staff_cookie)).await;
    assert_eq!(restored_leads, StatusCode::OK);
    let (_, restored_roles_html) = body_text(
        &router,
        &format!("/admin/roles?role={sales_role}"),
        Some(&delegated_cookie),
    )
    .await;
    assert!(restored_roles_html.contains("View leads: Own"));
    assert!(!restored_roles_html.contains("View leads: Off (owner switch)"));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn groups_ui_and_actions_enforce_permissions_validation_and_company_isolation(pool: PgPool) {
    use backbone_core::actions::{self, Ctx, people, plugins, roles, sessions};

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);
    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    let send_post = |path: &str, cookie: &str, body: &str| {
        let router = router.clone();
        let path = path.to_owned();
        let cookie = cookie.to_owned();
        let body = body.to_owned();
        async move {
            let request = Request::post(path)
                .header(header::ACCEPT, "text/html")
                .header(header::COOKIE, cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
                .await
                .unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };

    // Unauthenticated GET/POST refused 401/403.
    let (anon_get, _) = body_text(&router, "/admin/groups", None).await;
    assert_eq!(anon_get, StatusCode::UNAUTHORIZED);
    let (no_origin_save, _) = send(
        &router,
        post(
            "/admin/groups/save",
            Some(&owner_cookie),
            vec![],
            "group_id=&name=Nope",
        ),
    )
    .await;
    assert_eq!(no_origin_save, StatusCode::FORBIDDEN);
    let (no_origin_member, _) = send(
        &router,
        post(
            "/admin/groups/member",
            Some(&owner_cookie),
            vec![],
            "group=x&person=y&member=true",
        ),
    )
    .await;
    assert_eq!(no_origin_member, StatusCode::FORBIDDEN);

    actions::run::<plugins::Toggle>(
        &owner_ctx,
        plugins::Switch {
            plugin: "my_work".to_owned(),
            enabled: true,
        },
    )
    .await
    .unwrap();

    // Invite Asha (invited) and create active staff Bo with a session.
    let invited_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Asha Rao".to_owned(),
            email: "asha@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    let staff_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Bo Patel".to_owned(),
            email: "bo@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(staff_id)
        .execute(&pool)
        .await
        .unwrap();
    let staff_raw = "44".repeat(32);
    let staff_hash = sessions::digest(&staff_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(staff_id)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let staff_cookie = format!("__Host-session={staff_raw}");

    let snapshot = || async {
        sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
            r#"SELECT (SELECT count(*) FROM "group"),
                      (SELECT count(*) FROM group_member),
                      (SELECT count(*) FROM group_grant),
                      (SELECT count(*) FROM event WHERE kind LIKE 'group.%'),
                      (SELECT count(*) FROM audit_entry WHERE action LIKE 'core.group_%')"#,
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    // Unauthorized staff Bo and Team-scope admin.roles Bo get 403 on GET/POST without DB writes.
    let before_unauth = snapshot().await;
    assert_eq!(
        body_text(&router, "/admin/groups", Some(&staff_cookie))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_post(
            "/admin/groups/save",
            &staff_cookie,
            "group_id=&name=Unauthorized",
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let team_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Team Roles Admin".to_owned(),
            grid: vec![roles::Cell {
                capability: "admin.roles".to_owned(),
                level: roles::Level::Team,
            }],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: staff_id,
            role: team_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        body_text(&router, "/admin/groups", Some(&staff_cookie))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_post(
            "/admin/groups/member",
            &staff_cookie,
            &format!(
                "group={}&person={}&member=true",
                uuid::Uuid::now_v7(),
                staff_id
            ),
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(snapshot().await, before_unauth);

    // Owner sees empty state on GET /admin/groups.
    let (empty_status, empty_html) = body_text(&router, "/admin/groups", Some(&owner_cookie)).await;
    assert_eq!(empty_status, StatusCode::OK);
    assert!(empty_html.contains("No groups yet"));

    // Create a group via POST /admin/groups/save, inspect detail, and rename it.
    let (create_status, create_html) = send_post(
        "/admin/groups/save",
        &owner_cookie,
        "group_id=&name=Operations",
    )
    .await;
    assert_eq!(create_status, StatusCode::OK);
    assert!(create_html.contains("Group saved."));
    assert!(create_html.contains("Operations"));
    assert!(create_html.contains("0 staff"));
    let ops_id: uuid::Uuid =
        sqlx::query_scalar(r#"SELECT id FROM "group" WHERE name = 'Operations'"#)
            .fetch_one(&pool)
            .await
            .unwrap();

    let (detail_status, detail_html) = body_text(
        &router,
        &format!("/admin/groups?group={ops_id}"),
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(detail_status, StatusCode::OK);
    assert!(detail_html.contains("Edit group: Operations"));
    assert!(detail_html.contains("Editing now"));

    let (rename_status, rename_html) = send_post(
        "/admin/groups/save",
        &owner_cookie,
        &format!("group_id={ops_id}&name=Ops+Team"),
    )
    .await;
    assert_eq!(rename_status, StatusCode::OK);
    assert!(rename_html.contains("Ops Team"));

    // Add invited Asha and active Bo; verify no privilege inheritance occurs and repeat is 409.
    let (add_asha_status, add_asha_html) = send_post(
        "/admin/groups/member",
        &owner_cookie,
        &format!("group={ops_id}&person={invited_id}&member=true"),
    )
    .await;
    assert_eq!(add_asha_status, StatusCode::OK);
    assert!(add_asha_html.contains("Group membership updated."));
    assert!(add_asha_html.contains("Asha Rao (Invited)"));
    assert!(add_asha_html.contains("1 staff"));

    let (add_bo_status, add_bo_html) = send_post(
        "/admin/groups/member",
        &owner_cookie,
        &format!("group={ops_id}&person={staff_id}&member=true"),
    )
    .await;
    assert_eq!(add_bo_status, StatusCode::OK);
    assert!(add_bo_html.contains("Bo Patel (Active)"));
    assert!(add_bo_html.contains("2 staff"));
    assert_eq!(
        body_text(&router, "/app/my_work", Some(&staff_cookie))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let (dup_member_status, dup_member_html) = send_post(
        "/admin/groups/member",
        &owner_cookie,
        &format!("group={ops_id}&person={staff_id}&member=true"),
    )
    .await;
    assert_eq!(dup_member_status, StatusCode::CONFLICT);
    assert!(dup_member_html.contains("already has that group membership state"));

    let (dup_name_status, dup_name_html) = send_post(
        "/admin/groups/save",
        &owner_cookie,
        "group_id=&name=ops+team",
    )
    .await;
    assert_eq!(dup_name_status, StatusCode::CONFLICT);
    assert!(dup_name_html.contains("already exists"));

    let (remove_bo_status, remove_bo_html) = send_post(
        "/admin/groups/member",
        &owner_cookie,
        &format!("group={ops_id}&person={staff_id}&member=false"),
    )
    .await;
    assert_eq!(remove_bo_status, StatusCode::OK);
    assert!(remove_bo_html.contains("1 staff"));
    assert!(!remove_bo_html.contains("Bo Patel (Active)</li>"));

    // Forged / malformed submissions are refused 400 without DB writes.
    let before_forged = snapshot().await;
    assert_eq!(
        body_text(
            &router,
            "/admin/groups?group=not-a-uuid",
            Some(&owner_cookie)
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        body_text(
            &router,
            &format!("/admin/groups?group={ops_id}&extra=1"),
            Some(&owner_cookie),
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    for forged_save in [
        "group_id=&name=",
        "group_id=not-a-uuid&name=Bad",
        &format!("group_id={}&name=Nil", uuid::Uuid::nil()),
        "group_id=&name=Extra&extra=field",
        "name=MissingGroupId",
    ] {
        assert_eq!(
            send_post("/admin/groups/save", &owner_cookie, forged_save)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    for forged_member in [
        &format!("group=bad&person={staff_id}&member=true"),
        &format!("group={}&person={staff_id}&member=true", uuid::Uuid::nil()),
        &format!("group={ops_id}&person=bad&member=true"),
        &format!("group={ops_id}&person={}&member=true", uuid::Uuid::nil()),
        &format!("group={ops_id}&person={staff_id}&member=maybe"),
        &format!("group={ops_id}&person={staff_id}&member=true&extra=1"),
        &format!("group={ops_id}&person={staff_id}"),
    ] {
        assert_eq!(
            send_post("/admin/groups/member", &owner_cookie, forged_member)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(snapshot().await, before_forged);

    // Cross-company isolation on GET and POST /admin/groups* including foreign group IDs.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let foreign_company = uuid::Uuid::now_v7();
    let foreign_owner = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
         VALUES ($1, $2, 'Foreign Co', 'UTC', 'GBP', 1, 'GB')",
    )
    .bind(foreign_company)
    .bind(foreign_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $1, 'Foreign Owner', 'foreign-owner@example.invalid', 'active')",
    )
    .bind(foreign_owner)
    .bind(foreign_company)
    .execute(&pool)
    .await
    .unwrap();
    let foreign_group: uuid::Uuid = sqlx::query_scalar(
        r#"INSERT INTO "group" (id, created_by, name)
           VALUES (gen_random_uuid(), $1, 'Foreign Secret Group') RETURNING id"#,
    )
    .bind(foreign_owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO group_member (id, created_by, group_id, person_id)
         VALUES (gen_random_uuid(), $1, $2, $1)",
    )
    .bind(foreign_owner)
    .bind(foreign_group)
    .execute(&pool)
    .await
    .unwrap();

    let (page_status, page_html) = body_text(&router, "/admin/groups", Some(&owner_cookie)).await;
    assert_eq!(page_status, StatusCode::OK);
    assert!(!page_html.contains("Foreign Secret Group"));
    assert!(!page_html.contains("Foreign Owner"));

    assert_eq!(
        body_text(
            &router,
            &format!("/admin/groups?group={foreign_group}"),
            Some(&owner_cookie),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let before_cross = snapshot().await;
    assert_eq!(
        send_post(
            "/admin/groups/save",
            &owner_cookie,
            &format!("group_id={foreign_group}&name=Stolen+Group"),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    for (group, person) in [
        (foreign_group, staff_id),
        (ops_id, foreign_owner),
        (foreign_group, foreign_owner),
    ] {
        for member in ["true", "false"] {
            assert_eq!(
                send_post(
                    "/admin/groups/member",
                    &owner_cookie,
                    &format!("group={group}&person={person}&member={member}"),
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
        }
    }
    assert_eq!(snapshot().await, before_cross);
    let foreign_group_name: String =
        sqlx::query_scalar(r#"SELECT name FROM "group" WHERE id = $1"#)
            .bind(foreign_group)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(foreign_group_name, "Foreign Secret Group");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn admin_view_as_is_read_only_company_scoped_and_matches_role_and_plugin_changes(
    pool: PgPool,
) {
    use backbone_core::actions::{self, Ctx, people, plugins, roles, sessions};

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);

    // Anonymous GET /admin/view-as is refused 401.
    let (anon_status, _) = body_text(&router, "/admin/view-as", None).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);

    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    let send_post = |path: &str, cookie: &str, body: &str| {
        let router = router.clone();
        let path = path.to_owned();
        let cookie = cookie.to_owned();
        let body = body.to_owned();
        async move {
            let request = Request::post(path)
                .header(header::ACCEPT, "text/html")
                .header(header::COOKIE, cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
                .await
                .unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };

    // Missing Origin is refused with 403.
    let (no_origin, _) = send(
        &router,
        post(
            "/admin/view-as",
            Some(&owner_cookie),
            vec![],
            "person=00000000-0000-0000-0000-000000000001",
        ),
    )
    .await;
    assert_eq!(no_origin, StatusCode::FORBIDDEN);

    // Enable my_work and leads for the company.
    for plugin in ["my_work", "leads"] {
        actions::run::<plugins::Toggle>(
            &owner_ctx,
            plugins::Switch {
                plugin: plugin.to_owned(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    }

    // Invite Asha (stays invited) and create active Bo without All-scope admin.roles.
    let invited_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Asha Rao".to_owned(),
            email: "asha@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    let staff_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Bo Patel".to_owned(),
            email: "bo@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(staff_id)
        .execute(&pool)
        .await
        .unwrap();
    let staff_raw = "44".repeat(32);
    let staff_hash = sessions::digest(&staff_raw).unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(staff_id)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let staff_cookie = format!("__Host-session={staff_raw}");

    let snapshot = || async {
        sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM session),
                    (SELECT count(*) FROM person_role),
                    (SELECT count(*) FROM role_grant),
                    (SELECT count(*) FROM role_deny),
                    (SELECT count(*) FROM event),
                    (SELECT count(*) FROM audit_entry)",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    // Staff without admin.roles All (and with Team scope) is refused 403 without DB writes.
    let team_role = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Team Roles".to_owned(),
            grid: vec![roles::Cell {
                capability: "admin.roles".to_owned(),
                level: roles::Level::Team,
            }],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: staff_id,
            role: team_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let before_unauth = snapshot().await;
    assert_eq!(
        body_text(&router, "/admin/view-as", Some(&staff_cookie))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_post(
            "/admin/view-as",
            &staff_cookie,
            &format!("person={invited_id}")
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(snapshot().await, before_unauth);

    // Create Coordinator role with enabled plugin grants and assign to invited Asha.
    let coord_id = actions::run::<roles::Save>(
        &owner_ctx,
        roles::RoleInput {
            id: None,
            name: "Coordinator".to_owned(),
            grid: vec![
                roles::Cell {
                    capability: "my_work.view".to_owned(),
                    level: roles::Level::All,
                },
                roles::Cell {
                    capability: "leads.view".to_owned(),
                    level: roles::Level::Own,
                },
                roles::Cell {
                    capability: "leads.edit".to_owned(),
                    level: roles::Level::Team,
                },
            ],
        },
    )
    .await
    .unwrap();
    actions::run::<roles::Assign>(
        &owner_ctx,
        roles::AssignInput {
            person: invited_id,
            role: coord_id,
            assigned: true,
        },
    )
    .await
    .unwrap();

    // GET /admin/view-as loads selector cleanly without writing audit/events.
    let before_get = snapshot().await;
    let (get_status, get_html) = body_text(&router, "/admin/view-as", Some(&owner_cookie)).await;
    assert_eq!(get_status, StatusCode::OK);
    assert!(get_html.contains("Asha Rao (Invited)"));
    assert!(!get_html.contains("Viewing as Asha Rao"));
    assert_eq!(snapshot().await, before_get);

    // POST /admin/view-as shows effective experience, clear banner & exit, and does not impersonate.
    let before_preview = snapshot().await;
    let (preview_status, preview_html) = send_post(
        "/admin/view-as",
        &owner_cookie,
        &format!("person={invited_id}"),
    )
    .await;
    assert_eq!(preview_status, StatusCode::OK);
    let after_preview = snapshot().await;
    assert_eq!(
        after_preview,
        (
            before_preview.0,
            before_preview.1,
            before_preview.2,
            before_preview.3,
            before_preview.4 + 1,
            before_preview.5 + 1,
        )
    );
    for needle in [
        "Read-only preview",
        "Viewing as Asha Rao",
        "Invited",
        "Coordinator",
        "You are still signed in as yourself.",
        r#"href="/admin/view-as""#,
        "Exit view-as",
        "Open My work: All",
        "View leads: Own",
        "Create and edit leads: Team",
    ] {
        assert!(preview_html.contains(needle), "missing {needle}");
    }
    // Verify Menu preview lists both My work and Leads.
    let nav_start = preview_html.find("Menu preview").unwrap();
    let plugins_start = preview_html.find("Feature access").unwrap();
    assert!(preview_html[nav_start..plugins_start].contains("My work"));
    assert!(preview_html[nav_start..plugins_start].contains("Leads"));

    // Restrict Leads for Coordinator via owner plugin switch and re-preview Asha.
    actions::run::<backbone_core::actions::role_plugins::SetForRole>(
        &owner_ctx,
        backbone_core::actions::role_plugins::RoleSwitch {
            role_id: coord_id,
            plugin: "leads".to_owned(),
            available: false,
            acknowledged: true,
        },
    )
    .await
    .unwrap();
    let (repreview_status, repreview_html) = send_post(
        "/admin/view-as",
        &owner_cookie,
        &format!("person={invited_id}"),
    )
    .await;
    assert_eq!(repreview_status, StatusCode::OK);
    let nav_start2 = repreview_html.find("Menu preview").unwrap();
    let plugins_start2 = repreview_html.find("Feature access").unwrap();
    assert!(repreview_html[nav_start2..plugins_start2].contains("My work"));
    assert!(!repreview_html[nav_start2..plugins_start2].contains("Leads"));
    assert!(repreview_html.contains("Open My work: All"));
    assert!(repreview_html.contains("View leads: No access"));
    assert!(repreview_html.contains("Create and edit leads: No access"));

    // Exit returns to neutral selector without preview banner or audit writes.
    let before_exit = snapshot().await;
    let (exit_status, exit_html) = body_text(&router, "/admin/view-as", Some(&owner_cookie)).await;
    assert_eq!(exit_status, StatusCode::OK);
    assert!(!exit_html.contains("Viewing as Asha Rao"));
    assert_eq!(snapshot().await, before_exit);

    // Owner session remains intact and can inspect /admin/activity for core.view_as sentences.
    let (activity_status, activity_html) =
        body_text(&router, "/admin/activity", Some(&owner_cookie)).await;
    assert_eq!(activity_status, StatusCode::OK);
    assert!(activity_html.contains(&format!("previewed access as staff member {invited_id}")));

    // Malformed / forged queries and posts are refused 400 without DB writes.
    let before_forged = snapshot().await;
    for bad_get in [
        "/admin/view-as?extra=1",
        &format!("/admin/view-as?person={invited_id}"),
    ] {
        assert_eq!(
            body_text(&router, bad_get, Some(&owner_cookie)).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    for bad_post in [
        "person=",
        "person=not-a-uuid",
        &format!("person={}", uuid::Uuid::nil()),
        &format!("person={invited_id}&extra=1"),
        "other=1",
    ] {
        assert_eq!(
            send_post("/admin/view-as", &owner_cookie, bad_post).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(snapshot().await, before_forged);

    // Foreign company and anonymized people are refused 404 without DB writes or audit entries.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let foreign_company = uuid::Uuid::now_v7();
    let foreign_owner = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
         VALUES ($1, $2, 'Foreign Co', 'UTC', 'GBP', 1, 'GB')",
    )
    .bind(foreign_company)
    .bind(foreign_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $1, 'Foreign Owner', 'foreign-viewas@example.invalid', 'active')",
    )
    .bind(foreign_owner)
    .bind(foreign_company)
    .execute(&pool)
    .await
    .unwrap();
    let erased_id = actions::run::<people::Invite>(
        &owner_ctx,
        people::InviteInput {
            name: "Erased Person".to_owned(),
            email: "erased-viewas@example.invalid".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'inactive', anonymized_at = now() WHERE id = $1")
        .bind(erased_id)
        .execute(&pool)
        .await
        .unwrap();

    let (list_status, list_html) = body_text(&router, "/admin/view-as", Some(&owner_cookie)).await;
    assert_eq!(list_status, StatusCode::OK);
    assert!(!list_html.contains("Foreign Owner"));
    assert!(!list_html.contains("Erased Person"));

    let before_missing = snapshot().await;
    for target in [foreign_owner, erased_id, uuid::Uuid::now_v7()] {
        assert_eq!(
            send_post("/admin/view-as", &owner_cookie, &format!("person={target}"))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(snapshot().await, before_missing);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn gdpr_tools_and_retention_enforce_permissions_scopes_and_app_role_grants(pool: PgPool) {
    use backbone_core::actions::{
        self, Ctx, breach, consent, erase, people, retention, roles, sessions,
    };

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);

    // Anonymous requests are refused 401 without side effects.
    for path in ["/admin/gdpr", "/admin/gdpr/retention"] {
        let (status, _) = body_text(&router, path, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }

    let owner_cookie = sign_in(&router, &owner, None).await;
    let raw_owner = owner_cookie.split_once('=').unwrap().1;
    let owner_hash = sessions::digest(raw_owner).unwrap();
    let owner_ctx = Ctx {
        pool: &app_pool,
        session_hash: &owner_hash,
    };

    let before_reads = snapshot(&pool).await;
    let (tools_status, tools_html) = body_text(&router, "/admin/gdpr", Some(&owner_cookie)).await;
    assert_eq!(tools_status, StatusCode::OK);
    for needle in [
        "GDPR tools",
        r#"href="/gdpr/processing-register.csv""#,
        r#"href="/gdpr/breach-register.csv""#,
        r#"href="/gdpr/breach-register.pdf""#,
        "Download breach register (PDF)",
        r#"href="/gdpr/dpia-register.csv""#,
        r#"href="/admin/gdpr/retention""#,
        r#"href="/admin/people""#,
        r#"href="/gdpr/consent""#,
        "No impact assessments recorded yet.",
        "8 processing activities recorded.",
        "No breaches recorded yet.",
        "15 data types configured (0 in force).",
        "No non-owner staff accounts are available to erase yet.",
        "You haven’t given consent for anything yet.",
    ] {
        assert!(tools_html.contains(needle), "missing {needle}");
    }

    let (ret_status, ret_html) =
        body_text(&router, "/admin/gdpr/retention", Some(&owner_cookie)).await;
    assert_eq!(ret_status, StatusCode::OK);
    for needle in [
        "Retention rules",
        "Staff accounts",
        "Sessions",
        "Password reset codes",
        "Audit log",
        "Personal data exports",
        "Consent records",
        "Erasure records",
        "Processing register",
        "Not in force",
        "36500 days",
        r#"href="/admin/gdpr""#,
    ] {
        assert!(ret_html.contains(needle), "retention missing {needle}");
    }
    assert!(ret_html.contains("<form method=\"post\" action=\"/admin/gdpr/retention\""));
    assert!(!ret_html.contains("value=\"2192\""));
    assert_eq!(snapshot(&pool).await, before_reads);

    // Owner CSV register downloads still work under deployed app role.
    let (proc_csv_status, proc_csv_headers) = send(
        &router,
        get("/gdpr/processing-register.csv", Some(&owner_cookie)),
    )
    .await;
    assert_eq!(proc_csv_status, StatusCode::OK);
    assert_eq!(
        proc_csv_headers[header::CONTENT_TYPE],
        "text/csv; charset=utf-8"
    );
    let (breach_csv_status, _) = send(
        &router,
        get("/gdpr/breach-register.csv", Some(&owner_cookie)),
    )
    .await;
    assert_eq!(breach_csv_status, StatusCode::OK);
    let (breach_pdf_status, breach_pdf_headers, breach_pdf_bytes) = send_bytes(
        &router,
        get("/gdpr/breach-register.pdf", Some(&owner_cookie)),
    )
    .await;
    assert_eq!(breach_pdf_status, StatusCode::OK);
    assert_eq!(breach_pdf_headers[header::CONTENT_TYPE], "application/pdf");
    assert!(breach_pdf_bytes.starts_with(b"%PDF-"));
    assert!(
        String::from_utf8_lossy(&breach_pdf_bytes)
            .trim_end()
            .ends_with("%%EOF")
    );
    let (dpia_csv_status, _) =
        send(&router, get("/gdpr/dpia-register.csv", Some(&owner_cookie))).await;
    assert_eq!(dpia_csv_status, StatusCode::OK);

    let rule =
        "data_type=sessions&retention_days=90&in_force=true&justification=Annual+privacy+review";
    let save_rule = |cookie| post("/admin/gdpr/retention", Some(cookie), vec![ORIGIN], rule);
    assert_eq!(
        send(&router, save_rule(&owner_cookie)).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        retention::history(&owner_ctx, retention::DataType::Sessions)
            .await
            .unwrap()
            .len(),
        1
    );
    // Populate a retention change, a breach, a held non-owner person and owner consent.
    retention::save(
        &owner_ctx,
        retention::RetentionInput {
            data_type: retention::DataType::Sessions,
            retention_days: 90,
            in_force: true,
            justification: "Annual privacy review".to_owned(),
        },
    )
    .await
    .unwrap();
    let owner_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM person WHERE email = 'owner@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let aware_at: String = sqlx::query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC' - interval '1 hour', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    breach::record(
        &owner_ctx,
        breach::BreachFields {
            aware_at,
            incident_started_at: None,
            incident_ended_at: None,
            title: "Misdirected payroll summary".to_owned(),
            nature: vec!["confidentiality".to_owned()],
            description: "Summary sent to the wrong internal distribution list.".to_owned(),
            systems_affected: vec!["mail".to_owned()],
            data_categories: vec!["names".to_owned()],
            approx_data_subjects: Some(3),
            approx_records: Some(3),
            likely_consequences: "Low internal exposure.".to_owned(),
            containment: "Recalled message and rotated distribution list.".to_owned(),
            remediation: None,
            processing_role: "controller".to_owned(),
            controller_contact: None,
            privacy_contact: "privacy@example.invalid".to_owned(),
            risk_assessment: "unlikely".to_owned(),
            authority_decision: "no_notify".to_owned(),
            authority_rationale: Some("Unlikely to result in risk.".to_owned()),
            authority_notified_at: None,
            authority_reference: None,
            individuals_decision: "no_notify".to_owned(),
            individuals_rationale: Some("Not high risk.".to_owned()),
            individuals_notified_at: None,
            individuals_reference: None,
            status: "open".to_owned(),
            owner_id,
            review_due_on: None,
            follow_ups: vec![],
        },
    )
    .await
    .unwrap();
    consent::record(
        &owner_ctx,
        consent::ConsentInput {
            purpose: "directory_listing".to_owned(),
            notice_version: "2026-01-v1".to_owned(),
        },
    )
    .await
    .unwrap();

    // Helper to provision an active staff member with custom role permissions.
    let make_staff =
        |name: &str, email: &str, raw_token: &str, cells: Vec<(&str, roles::Level)>| {
            let pool = pool.clone();
            let app_pool = app_pool.clone();
            let name = name.to_owned();
            let email = email.to_owned();
            let raw_token = raw_token.to_owned();
            let cells: Vec<(String, roles::Level)> =
                cells.into_iter().map(|(c, l)| (c.to_owned(), l)).collect();
            async move {
                let owner_ctx = Ctx {
                    pool: &app_pool,
                    session_hash: &owner_hash,
                };
                let person_id = actions::run::<people::Invite>(
                    &owner_ctx,
                    people::InviteInput {
                        name: name.clone(),
                        email,
                    },
                )
                .await
                .unwrap();
                sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
                    .bind(person_id)
                    .execute(&pool)
                    .await
                    .unwrap();
                let role_id = actions::run::<roles::Save>(
                    &owner_ctx,
                    roles::RoleInput {
                        id: None,
                        name: format!("{name} Role"),
                        grid: cells
                            .into_iter()
                            .map(|(capability, level)| roles::Cell { capability, level })
                            .collect(),
                    },
                )
                .await
                .unwrap();
                actions::run::<roles::Assign>(
                    &owner_ctx,
                    roles::AssignInput {
                        person: person_id,
                        role: role_id,
                        assigned: true,
                    },
                )
                .await
                .unwrap();
                let hash = sessions::digest(&raw_token).unwrap();
                sqlx::query(
                    "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
                 VALUES ($1, $2, $2, $3, clock_timestamp() + interval '1 hour')",
                )
                .bind(uuid::Uuid::now_v7())
                .bind(person_id)
                .bind(&hash[..])
                .execute(&pool)
                .await
                .unwrap();
                (person_id, format!("__Host-session={raw_token}"))
            }
        };

    let (held_person_id, team_settings_cookie) = make_staff(
        "Team Scope",
        "team-scope@example.invalid",
        &"51".repeat(32),
        vec![
            ("admin.settings", roles::Level::Team),
            ("admin.people", roles::Level::Own),
        ],
    )
    .await;
    erase::set_hold(
        &owner_ctx,
        erase::HoldInput {
            target: held_person_id,
            hold: true,
            reason: "Tax audit retention hold".to_owned(),
        },
    )
    .await
    .unwrap();
    let (_, settings_only_cookie) = make_staff(
        "Settings Admin",
        "settings-admin@example.invalid",
        &"52".repeat(32),
        vec![("admin.settings", roles::Level::All)],
    )
    .await;
    let (_, people_only_cookie) = make_staff(
        "People Admin",
        "people-admin@example.invalid",
        &"53".repeat(32),
        vec![("admin.people", roles::Level::All)],
    )
    .await;
    let (_, no_gdpr_cookie) = make_staff(
        "Roles Only",
        "roles-only@example.invalid",
        &"54".repeat(32),
        vec![("admin.roles", roles::Level::All)],
    )
    .await;

    // Owner now sees updated counts including held staff, breach, in-force retention and active consent.
    let (updated_status, updated_html) =
        body_text(&router, "/admin/gdpr", Some(&owner_cookie)).await;
    assert_eq!(updated_status, StatusCode::OK);
    for needle in [
        "1 breaches recorded.",
        "15 data types configured (1 in force).",
        "4 non-owner staff accounts in the staff directory.",
        "1 currently under legal hold.",
        "1 active consent records (1 total).",
    ] {
        assert!(updated_html.contains(needle), "updated missing {needle}");
    }
    let (_, updated_ret_html) =
        body_text(&router, "/admin/gdpr/retention", Some(&owner_cookie)).await;
    assert!(updated_ret_html.contains("90 days"));
    assert!(updated_ret_html.contains("In force"));

    // Non-All scopes and unrelated admin roles are refused 403 without disclosure.
    for (label, cookie) in [
        ("team/own scopes", &team_settings_cookie),
        ("roles only", &no_gdpr_cookie),
    ] {
        assert_eq!(
            send(&router, save_rule(cookie)).await.0,
            StatusCode::FORBIDDEN
        );
        for path in ["/admin/gdpr", "/admin/gdpr/retention"] {
            let (status, html) = body_text(&router, path, Some(cookie)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{label} {path}");
            assert!(!html.contains("/gdpr/processing-register.csv"));
            assert!(!html.contains("/gdpr/breach-register.csv"));
            assert!(!html.contains("/gdpr/breach-register.pdf"));
            assert!(!html.contains("/gdpr/dpia-register.csv"));
            assert!(!html.contains("/admin/gdpr/retention"));
            assert!(!html.contains("non-owner staff accounts"));
        }
        let (pdf_status, _) = send(&router, get("/gdpr/breach-register.pdf", Some(cookie))).await;
        assert_eq!(pdf_status, StatusCode::FORBIDDEN, "{label} breach pdf");
    }

    // admin.settings (All) sees registers + retention + self consent, never People/erasure.
    let (so_status, so_html) = body_text(&router, "/admin/gdpr", Some(&settings_only_cookie)).await;
    assert_eq!(so_status, StatusCode::OK);
    let so_main = &so_html[so_html.find("<main").unwrap()..so_html.find("</main>").unwrap()];
    assert!(so_main.contains(r#"href="/gdpr/processing-register.csv""#));
    assert!(so_main.contains(r#"href="/gdpr/breach-register.csv""#));
    assert!(so_main.contains(r#"href="/gdpr/breach-register.pdf""#));
    assert!(so_main.contains(r#"href="/gdpr/dpia-register.csv""#));
    assert!(so_main.contains(r#"href="/admin/gdpr/retention""#));
    assert!(so_main.contains(r#"href="/gdpr/consent""#));
    assert!(!so_main.contains(r#"href="/admin/people""#));
    assert!(!so_main.contains("non-owner staff accounts"));
    let (so_pdf_status, so_pdf_headers, so_pdf_bytes) = send_bytes(
        &router,
        get("/gdpr/breach-register.pdf", Some(&settings_only_cookie)),
    )
    .await;
    assert_eq!(so_pdf_status, StatusCode::OK);
    assert_eq!(so_pdf_headers[header::CONTENT_TYPE], "application/pdf");
    assert!(so_pdf_bytes.starts_with(b"%PDF-"));
    let (so_ret_status, _) = body_text(
        &router,
        "/admin/gdpr/retention",
        Some(&settings_only_cookie),
    )
    .await;
    assert_eq!(so_ret_status, StatusCode::OK);

    // admin.people (All) sees erasure + self consent, never registers/retention, and is refused on register/retention endpoints.
    let (po_status, po_html) = body_text(&router, "/admin/gdpr", Some(&people_only_cookie)).await;
    assert_eq!(po_status, StatusCode::OK);
    let po_main = &po_html[po_html.find("<main").unwrap()..po_html.find("</main>").unwrap()];
    assert!(po_main.contains(r#"href="/admin/people""#));
    assert!(po_main.contains(r#"href="/gdpr/consent""#));
    assert!(!po_main.contains(r#"href="/gdpr/processing-register.csv""#));
    assert!(!po_main.contains(r#"href="/gdpr/breach-register.csv""#));
    assert!(!po_main.contains(r#"href="/gdpr/breach-register.pdf""#));
    assert!(!po_main.contains(r#"href="/gdpr/dpia-register.csv""#));
    assert!(!po_main.contains(r#"href="/admin/gdpr/retention""#));
    for path in [
        "/admin/gdpr/retention",
        "/gdpr/processing-register.csv",
        "/gdpr/breach-register.csv",
        "/gdpr/breach-register.pdf",
        "/gdpr/dpia-register.csv",
    ] {
        let (st, _) = body_text(&router, path, Some(&people_only_cookie)).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "people-only {path}");
    }

    // Expired session returns 401 under SET ROLE app.
    sqlx::query("UPDATE session SET expires_at = clock_timestamp() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    for path in ["/admin/gdpr", "/admin/gdpr/retention"] {
        let (status, _) = body_text(&router, path, Some(&owner_cookie)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "expired {path}");
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn gdpr_tools_hides_oversized_breach_downloads_and_refuses_pdf_over_limit(pool: PgPool) {
    use backbone_core::actions::breach;

    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);
    let owner_cookie = sign_in(&router, &owner, None).await;

    let (owner_id, company_id): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT id, company_id FROM person WHERE email = 'owner@example.invalid'")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO breach_incident (
            id, created_by, company_id, aware_at_original, aware_at, title,
            nature, description, systems_affected, data_categories,
            likely_consequences, containment, processing_role, privacy_contact,
            risk_assessment, authority_decision, individuals_decision, status, owner_id
         )
         SELECT gen_random_uuid(), $1, $2, now(), now(), 'Incident ' || n,
                ARRAY['confidentiality'], 'Synthetic bulk breach', ARRAY['mail'], ARRAY['names'],
                'Low exposure', 'Contained', 'controller', 'privacy@example.invalid',
                'unlikely', 'pending', 'pending', 'open', $1
         FROM generate_series(1, $3) AS n",
    )
    .bind(owner_id)
    .bind(company_id)
    .bind(breach::REGISTER_ROW_CAP as i64 + 1)
    .execute(&pool)
    .await
    .unwrap();

    let (status, html) = body_text(&router, "/admin/gdpr", Some(&owner_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let main = &html[html.find("<main").unwrap()..html.find("</main>").unwrap()];
    assert!(main.contains("5,000-row single-download limit"));
    assert!(main.contains(r#"href="/gdpr/processing-register.csv""#));
    assert!(main.contains(r#"href="/gdpr/dpia-register.csv""#));
    assert!(!main.contains(r#"href="/gdpr/breach-register.csv""#));
    assert!(!main.contains(r#"href="/gdpr/breach-register.pdf""#));

    let before_audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action = 'core.breach_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    for path in ["/gdpr/breach-register.csv", "/gdpr/breach-register.pdf"] {
        let (dl_status, dl_body) = body_text(&router, path, Some(&owner_cookie)).await;
        assert_eq!(dl_status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        assert!(dl_body.contains("too large"));
    }
    let after_audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action = 'core.breach_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_audits, before_audits);
}

fn sample_screen<'a>(
    _: &'a backbone_core::actions::Ctx<'a>,
    path: &'a str,
) -> backbone_core::screens::ScreenFuture<'a> {
    use backbone_core::actions::ActionError;
    use backbone_core::screens::{Block, Cell, Screen};
    Box::pin(async move {
        match path {
            "" | "list" => Ok(Screen {
                title: "projects-tasks-title",
                blocks: vec![
                    Block::Section(Cell::Text("2027-01-15".into())),
                    Block::Link {
                        label: "projects-calendar-next",
                        to: "calendar/2027-02".into(),
                    },
                    Block::Link {
                        label: "projects-calendar-previous",
                        to: "../evil\"><script>".into(),
                    },
                    Block::Table {
                        head: vec!["projects-col-task", "projects-col-status"],
                        rows: vec![vec![
                            Cell::Text("<b>Book</b> the venue".into()),
                            Cell::Label("projects-status-doing"),
                        ]],
                        empty: "projects-tasks-empty",
                    },
                ],
            }),
            "empty" => Ok(Screen {
                title: "projects-tasks-title",
                blocks: vec![Block::Table {
                    head: vec!["projects-col-task"],
                    rows: Vec::new(),
                    empty: "projects-tasks-empty",
                }],
            }),
            "denied" => Err(ActionError::Denied),
            _ => Err(ActionError::NotFound),
        }
    })
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_plugin_screen_renders_escaped_rows_and_refuses_unknown_denied_and_disabled_pages(
    pool: PgPool,
) {
    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&router, &owner, None).await;
    backbone_core::screens::register("leads", sample_screen);
    // Switched off, the screen is not reachable and not described.
    let (status, _) = body_text(&router, "/app/leads/list", Some(&cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for plugin in ["my_work", "leads"] {
        let (status, _) = send(
            &router,
            post(
                "/api/plugins",
                Some(&cookie),
                vec![ORIGIN],
                &format!("plugin={plugin}&enabled=true"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    for path in ["/app/leads", "/app/leads/list"] {
        let (status, html) = body_text(&router, path, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(html.contains(">Tasks</h1>"));
        assert!(html.contains("&lt;b&gt;Book&lt;/b&gt; the venue"));
        assert!(!html.contains("<b>Book</b>"));
        assert!(html.contains("Doing"));
        assert!(html.contains("2027-01-15"));
        assert!(html.contains(r#"href="/app/leads/calendar/2027-02""#));
        assert!(!html.contains("evil"));
    }
    let (status, _) = body_text(&router, "/app/leads/calendar/2027-02", Some(&cookie)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "the sample plugin has no such page"
    );
    let (status, html) = body_text(&router, "/app/leads/empty", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("No tasks yet"));
    let (status, _) = body_text(&router, "/app/leads/nope", Some(&cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = body_text(&router, "/app/leads/denied", Some(&cookie)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = body_text(&router, "/app/leads/list", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = body_text(&router, "/app/unknown/list", Some(&cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

fn board_screen<'a>(
    _: &'a backbone_core::actions::Ctx<'a>,
    _: &'a str,
) -> backbone_core::screens::ScreenFuture<'a> {
    use backbone_core::screens::{Block, BoardCard, BoardColumn, Screen};
    Box::pin(async {
        let column = |key: &'static str, label: &'static str, cards: Vec<BoardCard>| BoardColumn {
            key,
            label,
            cards,
        };
        Ok(Screen {
            title: "projects-board-title",
            blocks: vec![Block::Board {
                action: "move",
                id_field: "task",
                column_field: "to",
                columns: vec![
                    column(
                        "todo",
                        "projects-status-todo",
                        vec![BoardCard {
                            id: "card-1".into(),
                            title: "<b>Book</b> the venue".into(),
                        }],
                    ),
                    column("doing", "projects-status-doing", Vec::new()),
                    column("done", "projects-status-done", Vec::new()),
                ],
            }],
        })
    })
}

fn board_action<'a>(
    _: &'a backbone_core::actions::Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> backbone_core::screens::ScreenActionFuture<'a> {
    use backbone_core::actions::ActionError;
    Box::pin(async move {
        // The plugin never sees `back`, and sees every other field in order.
        assert!(form.iter().all(|(key, _)| key != "back"));
        match (name, form) {
            ("move", [(task, id), (to, column)]) if task == "task" && to == "to" => {
                match (id.as_str(), column.as_str()) {
                    ("card-1", "doing" | "done" | "to:other/page" | "to:../x") => {
                        Ok(column.clone())
                    }
                    ("card-1", "needs-reason") => Err(ActionError::Refused("page-missing")),
                    ("card-1", _) => Err(ActionError::Invalid),
                    ("locked", _) => Err(ActionError::Denied),
                    ("twin", _) => Err(ActionError::Conflict),
                    _ => Err(ActionError::NotFound),
                }
            }
            ("move", _) => Err(ActionError::Invalid),
            // An action may name another page of the plugin to go to.
            ("explain", [(_, page)]) => Ok(page.clone()),
            _ => Err(ActionError::NotFound),
        }
    })
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_board_renders_forms_and_a_script_and_a_move_is_decided_by_the_plugin(pool: PgPool) {
    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&router, &owner, None).await;
    backbone_core::screens::register("reports", board_screen);
    backbone_core::screens::register_actions("reports", board_action);
    let uri = "/app/reports/do/move";
    // Switched off: not reachable, and nothing is run.
    let (status, _) = send(
        &router,
        post(uri, Some(&cookie), vec![ORIGIN], "task=card-1&to=doing").wants_json(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for plugin in ["my_work", "reports"] {
        let (status, _) = send(
            &router,
            post(
                "/api/plugins",
                Some(&cookie),
                vec![ORIGIN],
                &format!("plugin={plugin}&enabled=true"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    // The page: one form per card, escaped title, one script from this origin, and a policy
    // that allows that script and only this origin's requests.
    let (status, headers, bytes) =
        send_bytes(&router, get("/app/reports/board", Some(&cookie))).await;
    let html = String::from_utf8(bytes).unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("&lt;b&gt;Book&lt;/b&gt; the venue"));
    assert!(!html.contains("<b>Book</b>"));
    assert!(html.contains(r#"action="/app/reports/do/move""#));
    assert_eq!(html.matches("/assets/board.js").count(), 1);
    assert!(html.contains(r#"name="to" value="doing""#));
    assert!(!html.contains(r#"<button class="btn btn-xs" type="submit" name="to" value="todo""#));
    let policy = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(policy.contains("script-src 'self'") && policy.contains("connect-src 'self'"));
    assert!(!policy.contains("unsafe"));
    // A page without a board keeps the strict policy.
    let (_, headers, _) = send_bytes(&router, get("/menu", Some(&cookie))).await;
    let policy = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(!policy.contains("script-src") && !policy.contains("connect-src"));
    // The script itself.
    let (status, headers, bytes) = send_bytes(&router, get("/assets/board.js", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(String::from_utf8(bytes).unwrap().contains("data-board"));

    // A script move gets the column the plugin reports.
    let (status, _, bytes) = send_bytes(
        &router,
        post(uri, Some(&cookie), vec![ORIGIN], "task=card-1&to=doing").wants_json(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(String::from_utf8(bytes).unwrap(), r#"{"column":"doing"}"#);
    // The page a form falls back to opens, with the slash it is redirected to.
    let (status, _) = send(&router, get("/app/reports/", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    // A plain form is redirected back to a page of the same plugin, and only to one.
    for (back, location) in [
        ("board", "/app/reports/board"),
        ("", "/app/reports"),
        ("//evil.example", "/app/reports"),
        ("..%2F..%2Fevil", "/app/reports"),
    ] {
        let body = format!("task=card-1&to=done&back={back}");
        let (status, headers) = send(&router, post(uri, Some(&cookie), vec![ORIGIN], &body)).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{back}");
        assert_eq!(headers[header::LOCATION], location, "{back}");
    }
    // `to:` sends a plain form to a page the plugin names, and only a page inside the plugin.
    for (answer, location) in [
        ("to:run/abc", "/app/reports/run/abc"),
        (
            "to:items/problem/char/8",
            "/app/reports/items/problem/char/8",
        ),
        ("to:%2F%2Fevil.example", "/app/reports/board"),
        ("to:https%3A%2F%2Fevil.example", "/app/reports/board"),
        ("to:..%2Fx", "/app/reports/board"),
        ("to:", "/app/reports/board"),
        ("run/abc", "/app/reports/board"),
    ] {
        let body = format!("page={answer}&back=board");
        let (status, headers) = send(
            &router,
            post(
                "/app/reports/do/explain",
                Some(&cookie),
                vec![ORIGIN],
                &body,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{answer}");
        assert_eq!(headers[header::LOCATION], location, "{answer}");
    }
    // A plugin may send the person to a page of its own with `to:`, held to the same characters.
    for (to, location) in [
        ("to%3Aother%2Fpage", "/app/reports/other/page"),
        ("to%3A..%2Fx", "/app/reports/board"),
    ] {
        let body = format!("task=card-1&to={to}&back=board");
        let (status, headers) = send(&router, post(uri, Some(&cookie), vec![ORIGIN], &body)).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{to}");
        assert_eq!(headers[header::LOCATION], location, "{to}");
    }
    // A plugin can give its own plain reason; the refusal page shows it (still a 400).
    let (status, _, bytes) = send_bytes(
        &router,
        post(
            uri,
            Some(&cookie),
            vec![ORIGIN],
            "task=card-1&to=needs-reason&back=board",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let page = String::from_utf8(bytes).unwrap();
    assert!(page.contains("We can’t find that page."), "{page}");
    assert!(!page.contains("did not go through"), "{page}");
    // Refusals: the plugin's own answers pass through, nothing else is run.
    for (body, wanted) in [
        ("task=card-1&to=nowhere", StatusCode::BAD_REQUEST),
        ("task=locked&to=doing", StatusCode::FORBIDDEN),
        ("task=gone&to=doing", StatusCode::NOT_FOUND),
        ("task=twin&to=doing", StatusCode::CONFLICT),
        ("to=doing", StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = send(
            &router,
            post(uri, Some(&cookie), vec![ORIGIN], body).wants_json(),
        )
        .await;
        assert_eq!(status, wanted, "{body}");
    }
    // A refused form says what was wrong, and only a real refusal says there is no access. A
    // signed-in person is offered the menu, not sign-in.
    for (body, wanted, said) in [
        (
            "task=card-1&to=nowhere",
            StatusCode::BAD_REQUEST,
            "nothing was saved",
        ),
        ("task=twin&to=doing", StatusCode::CONFLICT, "already exists"),
        (
            "task=locked&to=doing",
            StatusCode::FORBIDDEN,
            "don’t have access",
        ),
    ] {
        let (status, _, page) =
            send_bytes(&router, post(uri, Some(&cookie), vec![ORIGIN], body)).await;
        let page = String::from_utf8_lossy(&page);
        assert_eq!(status, wanted, "{body}");
        assert!(page.contains(said), "{body}: {page}");
        assert!(
            page.contains("Back to menu") && !page.contains("Sign in"),
            "{body}: {page}"
        );
        if wanted != StatusCode::FORBIDDEN {
            assert!(!page.contains("don’t have access"), "{body}");
        }
    }
    let (status, _) = send(
        &router,
        post(
            "/app/reports/do/other",
            Some(&cookie),
            vec![ORIGIN],
            "task=card-1&to=done",
        )
        .wants_json(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // No origin or a foreign one, and no session, run nothing.
    for origins in [vec![], vec!["https://evil.example"]] {
        let (status, _) = send(
            &router,
            post(uri, Some(&cookie), origins, "task=card-1&to=doing").wants_json(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _) = send(
        &router,
        post(uri, None, vec![ORIGIN], "task=card-1&to=doing").wants_json(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

type Seen = (String, i64, Vec<(String, String)>);
static UPLOADS: std::sync::Mutex<Vec<Seen>> = std::sync::Mutex::new(Vec::new());

fn stub_upload<'a>(
    _: &'a backbone_core::actions::Ctx<'a>,
    fields: &'a [(String, String)],
    pending: backbone_core::screens::PendingUpload,
) -> backbone_core::screens::UploadFuture<'a> {
    Box::pin(async move {
        UPLOADS
            .lock()
            .unwrap()
            .push((pending.name, pending.size_bytes, fields.to_vec()));
        if fields
            .iter()
            .any(|(key, value)| key == "task" && value == "refuse")
        {
            return Err(backbone_core::actions::ActionError::Denied);
        }
        Ok(())
    })
}

fn stub_download<'a>(
    _: &'a backbone_core::actions::Ctx<'a>,
    id: &'a str,
) -> backbone_core::screens::DownloadFuture<'a> {
    Box::pin(async move {
        if id != "one" {
            return Err(backbone_core::actions::ActionError::NotFound);
        }
        let path = std::env::temp_dir().join(format!("bb-web-download-{}", std::process::id()));
        std::fs::write(
            &path,
            [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3],
        )
        .unwrap();
        Ok(backbone_core::screens::DownloadFile {
            name: "Plan \"v2\"\r\nX: y é.png".into(),
            content_type: "image/png",
            size_bytes: 11,
            file: std::fs::File::open(path).unwrap(),
        })
    })
}

fn multipart_body(boundary: &str, fields: &[(&str, &str)], file: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    if let Some((filename, bytes)) = file {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn plugin_uploads_are_checked_before_the_plugin_sees_them_and_downloads_cannot_be_run(
    pool: PgPool,
) {
    use backbone_core::actions::files::FileStores;
    let root = std::env::temp_dir().join(format!("bb-web-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    FileStores::open(&root).unwrap().install();
    backbone_core::screens::register_files(
        "leads",
        backbone_core::screens::FileHooks {
            upload: stub_upload,
            download: stub_download,
        },
    );
    let router = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&router, &owner, None).await;
    for plugin in ["my_work", "leads"] {
        let (status, _) = send(
            &router,
            post(
                "/api/plugins",
                Some(&cookie),
                vec![ORIGIN],
                &format!("plugin={plugin}&enabled=true"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let png = [
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..],
        &[7u8; 40][..],
    ]
    .concat();
    let b = "XBOUNDARYX";
    let up = |origins: Vec<&'static str>, cookie: Option<&'static str>, body: Vec<u8>| {
        let router = router.clone();
        async move { send_multipart(&router, "/app/leads/upload", cookie, origins, b, body).await }
    };
    let cookie: &'static str = Box::leak(cookie.into_boxed_str());

    // A good upload reaches the plugin with the fields (but not `back`), and bounces back.
    let good = multipart_body(
        b,
        &[("task", "t1"), ("back", "task/t1")],
        Some(("plan.png", &png)),
    );
    let (status, headers, _) = up(vec![ORIGIN], Some(cookie), good.clone()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/app/leads/task/t1");
    {
        let seen = UPLOADS.lock().unwrap();
        let last = seen.last().unwrap();
        assert_eq!((last.0.as_str(), last.1), ("plan.png", png.len() as i64));
        assert_eq!(last.2, vec![("task".to_owned(), "t1".to_owned())]);
    }
    // Staged bytes are always discarded.
    let leftovers = std::fs::read_dir(root.join("staging")).unwrap().count();
    assert_eq!(leftovers, 0);

    let count = || UPLOADS.lock().unwrap().len();
    let before = count();
    // Wrong origin, no session, no file, unknown plugin, not an image/PDF: the plugin never runs.
    assert_eq!(
        up(vec!["https://evil.example"], Some(cookie), good.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        up(vec![ORIGIN], None, good.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        up(
            vec![ORIGIN],
            Some(cookie),
            multipart_body(b, &[("task", "t1")], None)
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_multipart(
            &router,
            "/app/nothing/upload",
            Some(cookie),
            vec![ORIGIN],
            b,
            good.clone()
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let text = multipart_body(b, &[("task", "t1")], Some(("a.png", b"just some text")));
    // Refusals say in plain words what went wrong.
    let (status, _, page) = up(vec![ORIGIN], Some(cookie), text).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(String::from_utf8_lossy(&page).contains("Use a PDF, PNG or JPEG"));
    let big = [&png[..8], &vec![0u8; 10 * 1024 * 1024][..]].concat();
    let too_big = multipart_body(b, &[("task", "t1")], Some(("big.png", &big)));
    let (status, _, page) = up(vec![ORIGIN], Some(cookie), too_big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(String::from_utf8_lossy(&page).contains("That file is too large"));
    assert_eq!(count(), before);
    assert_eq!(std::fs::read_dir(root.join("staging")).unwrap().count(), 0);
    // The plugin's own refusal is passed on, and the staged bytes are still discarded.
    let refused = multipart_body(b, &[("task", "refuse")], Some(("p.png", &png)));
    assert_eq!(
        up(vec![ORIGIN], Some(cookie), refused).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(std::fs::read_dir(root.join("staging")).unwrap().count(), 0);

    // Eight uploads a minute per session: this session has made six requests that got this
    // far, so two more go through and the next is told to wait, without reaching the plugin.
    let before = count();
    for _ in 0..2 {
        assert_eq!(
            up(vec![ORIGIN], Some(cookie), good.clone()).await.0,
            StatusCode::SEE_OTHER
        );
    }
    let (status, _, _) = up(vec![ORIGIN], Some(cookie), good.clone()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(count(), before + 2);
    assert_eq!(std::fs::read_dir(root.join("staging")).unwrap().count(), 0);

    // Downloads: attachment, nosniff, no caching, a safe generated name plus an encoded real one.
    let (status, headers, body) =
        send_bytes(&router, get("/app/leads/download/one", Some(cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.len(), 11);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    let disposition = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(disposition.starts_with("attachment; filename=\"attachment.png\"; filename*=UTF-8''"));
    assert!(disposition.is_ascii() && !disposition.contains('\r') && !disposition.contains('\n'));
    assert!(disposition.contains("Plan%20%22v2%22%0D%0AX%3A%20y%20%C3%A9.png"));
    assert_eq!(
        send_bytes(&router, get("/app/leads/download/two", Some(cookie)))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_bytes(&router, get("/app/leads/download/one", None))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Every kind of response carries the baseline headers, not only rendered pages: a success, a
/// missing page, a wrong method, a refusal, a redirect and JSON. A page that sets its own
/// policy (the board) keeps it.
#[sqlx::test(migrations = "../../migrations/core")]
async fn every_response_carries_the_baseline_headers(pool: PgPool) {
    let app = app(&pool);
    let owner = testing::install_owner(&pool, KEY).await;
    let cookie = sign_in(&app, &owner, None).await;
    let calls = [
        ("success page", get("/menu", Some(&cookie))),
        ("signed-out page", get("/menu", None)),
        ("sign-in page", get("/sign-in", None)),
        ("unknown path", get("/no/such/page", Some(&cookie))),
        (
            "unknown plugin page",
            get("/app/nothing/here", Some(&cookie)),
        ),
        ("wrong method", get("/sign-out", Some(&cookie))),
        ("json", get("/api/plugins", Some(&cookie))),
        (
            "refused origin",
            post(
                "/theme",
                Some(&cookie),
                vec!["https://other.invalid"],
                "theme=dark",
            ),
        ),
        ("asset", get("/assets/theme.css", Some(&cookie))),
    ];
    for (what, call) in calls {
        let (status, headers) = send(&app, call).await;
        assert_eq!(
            headers[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff",
            "{what} ({status})"
        );
        assert_eq!(
            headers[header::REFERRER_POLICY],
            "same-origin",
            "{what} ({status})"
        );
        let policy = headers
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap_or_else(|| panic!("{what} ({status}) has no CSP"))
            .to_str()
            .unwrap();
        assert!(
            policy.contains("frame-ancestors 'none'"),
            "{what}: {policy}"
        );
        assert!(policy.contains("default-src 'none'"), "{what}: {policy}");
        assert!(!policy.contains("unsafe"), "{what}: {policy}");
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn employee_invitation_accept_login_menu_and_resend_under_app_role(pool: PgPool) {
    let owner = testing::install_owner(&pool, KEY).await;
    let app_pool = deployed_app_pool(&pool).await;
    let router = app(&app_pool);
    let owner_cookie = sign_in(&router, &owner, None).await;

    // Owner HTML login still lands on /settings/region.
    sqlx::query("UPDATE totp SET last_totp_step = 0")
        .execute(&pool)
        .await
        .unwrap();
    let owner_login_body = format!(
        "email={}&password={}&code={}",
        owner.email.replace('@', "%40"),
        owner.password,
        owner.code()
    );
    let owner_login_req = post("/sign-in", None, vec![ORIGIN], &owner_login_body).wants_html();
    let (owner_login_status, owner_login_headers) = send(&router, owner_login_req).await;
    assert_eq!(owner_login_status, StatusCode::SEE_OTHER);
    assert_eq!(owner_login_headers[header::LOCATION], "/settings/region");

    // Owner invites an employee through the web form.
    let email = "hire@example.invalid";
    let (invite_status, invite_headers, invite_html) = send_bytes(
        &router,
        post(
            "/admin/people/invite",
            Some(&owner_cookie),
            vec![ORIGIN],
            "name=New+Hire&email=hire%40example.invalid",
        ),
    )
    .await;
    assert_eq!(invite_status, StatusCode::OK);
    let invite_body = std::str::from_utf8(&invite_html).unwrap();
    assert!(invite_body.contains("Resend invitation"));
    assert_eq!(invite_headers[header::CACHE_CONTROL], "no-store");
    let employee_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM person WHERE email = $1")
        .bind(email)
        .fetch_one(&pool)
        .await
        .unwrap();

    // First invitation code is claimed and invalidated when admin clicks resend.
    let first_delivery = backbone_core::actions::outbox::claim(&app_pool)
        .await
        .unwrap()
        .unwrap();
    let first_code = match &first_delivery.template {
        backbone_core::actions::outbox::Template::Invitation { code } => code.to_string(),
        _ => panic!("expected invitation"),
    };
    backbone_core::actions::outbox::finish_sent(&app_pool, first_delivery)
        .await
        .unwrap();
    let (resend_status, _) = send(
        &router,
        post(
            &format!("/admin/people/{employee_id}/resend"),
            Some(&owner_cookie),
            vec![ORIGIN],
            "",
        ),
    )
    .await;
    assert_eq!(resend_status, StatusCode::OK);
    let (stale_status, _, _) = send_bytes(
        &router,
        post(
            "/accept-invite",
            None,
            vec![ORIGIN],
            &format!("email=hire%40example.invalid&code={first_code}"),
        ),
    )
    .await;
    assert_eq!(stale_status, StatusCode::BAD_REQUEST);

    // Worker claims the replacement invitation.
    let second_delivery = backbone_core::actions::outbox::claim(&app_pool)
        .await
        .unwrap()
        .unwrap();
    let second_code = match &second_delivery.template {
        backbone_core::actions::outbox::Template::Invitation { code } => code.to_string(),
        _ => panic!("expected replacement invitation"),
    };
    backbone_core::actions::outbox::finish_sent(&app_pool, second_delivery)
        .await
        .unwrap();

    // GET /accept-invite renders step 1 with no-store.
    let (page_status, page_headers, page_bytes) =
        send_bytes(&router, get("/accept-invite", None)).await;
    assert_eq!(page_status, StatusCode::OK);
    assert_eq!(page_headers[header::CACHE_CONTROL], "no-store");
    assert!(
        std::str::from_utf8(&page_bytes)
            .unwrap()
            .contains("/accept-invite")
    );

    // Exchange code for setup challenge and one-time TOTP key.
    let (start_status, start_headers, start_bytes) = send_bytes(
        &router,
        post(
            "/accept-invite",
            None,
            vec![ORIGIN],
            &format!("email=hire%40example.invalid&code={second_code}"),
        ),
    )
    .await;
    assert_eq!(start_status, StatusCode::OK);
    assert_eq!(start_headers[header::CACHE_CONTROL], "no-store");
    let start_html = std::str::from_utf8(&start_bytes).unwrap();
    let between = |haystack: &str, left: &str, right: &str| {
        let rest = haystack.split_once(left).unwrap().1;
        rest.split_once(right).unwrap().0.to_owned()
    };
    let challenge = between(start_html, r#"name="challenge" value=""#, r#"""#);
    let secret = between(start_html, "select-all\">", "</code>");

    // Wrong TOTP refuses generically without echoing secret or challenge.
    settle_step().await;
    let wrong = if testing::totp_code(&secret) == "000000" {
        "000001"
    } else {
        "000000"
    };
    let (bad_complete_status, _, bad_complete_bytes) = send_bytes(
        &router,
        post(
            "/accept-invite/complete",
            None,
            vec![ORIGIN],
            &format!(
                "email=hire%40example.invalid&challenge={challenge}&totp={wrong}&password=employee-password-15"
            ),
        ),
    )
    .await;
    assert_eq!(bad_complete_status, StatusCode::BAD_REQUEST);
    let bad_html = std::str::from_utf8(&bad_complete_bytes).unwrap();
    assert!(!bad_html.contains(&secret));
    assert!(!bad_html.contains(&challenge));
    assert!(bad_html.contains("Enter a new invitation code"));

    // Complete setup with a valid TOTP and 15+ char password; no session cookie is issued yet.
    while std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 30
        > 24
    {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    let otp = testing::totp_code(&secret);
    let (done_status, done_headers) = send(
        &router,
        post(
            "/accept-invite/complete",
            None,
            vec![ORIGIN],
            &format!(
                "email=hire%40example.invalid&challenge={challenge}&totp={otp}&password=employee-password-15"
            ),
        ),
    )
    .await;
    assert_eq!(done_status, StatusCode::SEE_OTHER);
    assert_eq!(done_headers[header::LOCATION], "/sign-in");
    assert!(done_headers.get(header::SET_COOKIE).is_none());

    // Immediate replay with the consumed TOTP step is refused.
    let (replay_status, _) = send(
        &router,
        post(
            "/sign-in",
            None,
            vec![ORIGIN],
            &format!("email=hire%40example.invalid&password=employee-password-15&code={otp}"),
        ),
    )
    .await;
    assert_eq!(replay_status, StatusCode::UNAUTHORIZED);

    // Next TOTP step signs the employee in and routes HTML login to /menu (no admin.settings needed).
    // Let the authenticator advance naturally. Do not modify replay state.
    let fresh = tokio::time::timeout(std::time::Duration::from_secs(65), async {
        loop {
            let next = testing::totp_code(&secret);
            if next != otp {
                break next;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("authenticator must advance");
    let emp_login_body =
        format!("email=hire%40example.invalid&password=employee-password-15&code={fresh}");
    let emp_login = post("/sign-in", None, vec![ORIGIN], &emp_login_body).wants_html();
    let (emp_status, emp_headers) = send(&router, emp_login).await;
    assert_eq!(emp_status, StatusCode::SEE_OTHER);
    assert_eq!(emp_headers[header::LOCATION], "/menu");
    let emp_cookie = emp_headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let (menu_status, menu_html) = body_text(&router, "/menu", Some(&emp_cookie)).await;
    assert_eq!(menu_status, StatusCode::OK);
    assert!(!menu_html.is_empty());
    // No links to screens that would refuse this person.
    for refused in ["/admin/", "/settings/region"] {
        assert!(
            !menu_html.contains(&format!("href=\"{refused}")),
            "{refused}"
        );
    }
}
