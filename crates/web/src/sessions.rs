use axum::{
    Form, Json, Router,
    body::Bytes,
    extract::Path,
    extract::{ConnectInfo, DefaultBodyLimit, Multipart, State, rejection::FormRejection},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
    routing::post,
};
use backbone_core::{
    actions::{self, ActionError, Ctx, brand, breach, dpia, plugins, processing, sessions},
    brand::BrandOverride,
    db::PgPool,
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use std::{
    collections::VecDeque,
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const COOKIE: &str = "__Host-session";
const THEME_COOKIE: &str = "__Host-theme";
const SIMPLE_COOKIE: &str = "__Host-simple";
mod screens;
pub mod shell;

struct Auth {
    kit: Arc<backbone_core::brand::Kit>,
    /// The same kit in the short, plain words of the simple view.
    simple_kit: Arc<backbone_core::brand::Kit>,
    pool: PgPool,
    origin: String,
    key: Zeroizing<[u8; 32]>,
    limit: Mutex<Attempts>,
    requests: Mutex<Attempts>,
    confirmations: Mutex<Attempts>,
    invite_starts: Mutex<Attempts>,
    invite_completions: Mutex<Attempts>,
    exports: Mutex<Attempts>,
    erasures: Mutex<Attempts>,
    uploads: Mutex<Attempts>,
}

struct Attempts {
    key: [u8; 32],
    window: VecDeque<(Instant, [u8; 32], [u8; 32])>,
}

impl Attempts {
    fn tag(&self, kind: u8, value: &str) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("fixed key size");
        mac.update(&[kind]);
        mac.update(value.as_bytes());
        mac.finalize().into_bytes().into()
    }

    fn allow(&mut self, now: Instant, ip: IpAddr, email: &str) -> bool {
        while self
            .window
            .front()
            .is_some_and(|(time, _, _)| now.duration_since(*time) >= Duration::from_secs(60))
        {
            self.window.pop_front();
        }
        if self.window.len() >= 240 {
            return false;
        }
        let peer = self.tag(1, &ip.to_canonical().to_string());
        let account = self.tag(2, &email.trim().to_lowercase());
        if self.window.iter().filter(|(_, p, _)| *p == peer).count() >= 60
            || self.window.iter().filter(|(_, _, a)| *a == account).count() >= 8
        {
            return false;
        }
        self.window.push_back((now, peer, account));
        true
    }
}

pub fn routes(pool: PgPool, kit: Arc<backbone_core::brand::Kit>) -> io::Result<Router> {
    let invalid = || io::Error::other("auth.config");
    let origin = std::env::var("PUBLIC_ORIGIN").map_err(|_| invalid())?;
    let uri = origin.parse::<Uri>().map_err(|_| invalid())?;
    let authority = uri.authority().ok_or_else(invalid)?;
    if authority.as_str().contains('@')
        || !matches!(
            (uri.scheme_str(), uri.host()),
            (Some("https"), Some(_)) | (Some("http"), Some("localhost"))
        )
        || origin != format!("{}://{}", uri.scheme_str().ok_or_else(invalid)?, authority)
    {
        return Err(invalid());
    }
    let mut key = Zeroizing::new([0; 32]);
    let encoded = Zeroizing::new(std::env::var("FIELD_KEY").map_err(|_| invalid())?);
    hex::decode_to_slice(encoded.as_bytes(), key.as_mut()).map_err(|_| invalid())?;
    backbone_core::fields::install(&key).map_err(|_| invalid())?;
    build(pool, kit, origin, key)
}

pub(crate) fn build(
    pool: PgPool,
    kit: Arc<backbone_core::brand::Kit>,
    origin: String,
    key: Zeroizing<[u8; 32]>,
) -> io::Result<Router> {
    let mut salt = [0; 32];
    getrandom::fill(&mut salt).map_err(|_| io::Error::other("auth.config"))?;
    let limit = || {
        Mutex::new(Attempts {
            key: salt,
            window: VecDeque::new(),
        })
    };
    let regular = Router::new()
        .route("/api/plugins", get(menu).post(toggle))
        .route("/api/plugins/{id}", get(plugin))
        .route("/", get(screens::login))
        .route("/sign-in", get(screens::login).post(screens::authenticate))
        .route("/settings/region", get(screens::region).post(screens::save))
        .route(
            "/password-reset",
            get(screens::forgot).post(screens::request_code),
        )
        .route(
            "/password-reset/confirm",
            get(screens::confirm).post(screens::change),
        )
        .route(
            "/accept-invite",
            get(screens::invite_start_page).post(screens::invite_start),
        )
        .route("/accept-invite/complete", post(screens::invite_complete))
        .route("/gdpr/export", get(download_export))
        .route("/people/{id}/export", get(download_export_admin))
        .route(
            "/gdpr/consent",
            get(screens::consent).post(screens::give_consent),
        )
        .route("/gdpr/consent/withdraw", post(screens::withdraw_consent))
        .route(
            "/gdpr/processing-register.csv",
            get(download_processing_register),
        )
        .route("/gdpr/breach-register.csv", get(download_breach_register))
        .route(
            "/gdpr/breach-register.pdf",
            get(download_breach_register_pdf),
        )
        .route("/gdpr/dpia-register.csv", get(download_dpia_register))
        .route("/menu", get(screens::menu))
        .route("/admin/people", get(screens::people))
        .route("/admin/people/invite", post(screens::invite_person))
        .route(
            "/admin/people/{id}/resend",
            post(screens::resend_invitation),
        )
        .route(
            "/admin/people/{id}/deactivate",
            post(screens::deactivate_person),
        )
        .route("/admin/people/{id}/erase", post(screens::erase_person))
        .route("/admin/roles", get(screens::roles_screen))
        .route("/admin/roles/save", post(screens::save_role))
        .route("/admin/roles/assign", post(screens::assign_role))
        .route("/admin/groups", get(screens::groups_screen))
        .route("/admin/groups/save", post(screens::save_group))
        .route("/admin/groups/member", post(screens::set_group_member))
        .route(
            "/admin/plugins",
            get(screens::plugins_screen).post(screens::switch_role_plugin),
        )
        .route(
            "/admin/view-as",
            get(screens::view_as_screen).post(screens::preview_view_as),
        )
        .route("/admin/activity", get(screens::activity))
        .route("/admin/gdpr", get(screens::gdpr_tools))
        .route(
            "/admin/gdpr/retention",
            get(screens::gdpr_retention).post(screens::save_retention),
        )
        .route("/app/{id}", get(screens::plugin_home))
        // A form without a `back` page is sent here, so it has to open the plugin home too.
        .route("/app/{id}/", get(screens::plugin_home))
        .route("/app/{id}/download/{item}", get(screens::plugin_download))
        .route("/app/{id}/{*page}", get(screens::plugin_page))
        .route("/assets/board.js", get(board_js))
        .route("/assets/theme.css", get(theme_css))
        .route("/assets/logo.png", get(logo_png))
        .route("/favicon.ico", get(favicon))
        .route("/theme", post(switch_theme))
        .route("/simple", post(switch_simple))
        .route("/sign-out", post(sign_out))
        .layer(DefaultBodyLimit::max(8192));
    // A posted screen form can carry a pasted file (a CSV import is up to 1 MiB, and form
    // encoding can triple that), so these routes take more than the rest.
    let screen_form_routes = Router::new()
        .route("/app/{id}/do/{action}", post(screens::plugin_do))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024));
    let brand_routes = Router::new()
        .route(
            "/admin/brand",
            get(screens::brand).post(screens::save_brand),
        )
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024));
    // One file of at most MAX_UPLOAD_BYTES plus its fields and framing.
    let upload_routes = Router::new()
        .route("/app/{id}/upload", post(screens::plugin_upload))
        .layer(DefaultBodyLimit::max(
            backbone_core::upload::MAX_UPLOAD_BYTES as usize + 64 * 1024,
        ));
    let simple_kit = kit
        .reworded(include_str!("../locales/simple.toml"))
        .map_err(io::Error::other)?;
    Ok(regular
        .merge(screen_form_routes)
        .merge(brand_routes)
        .merge(upload_routes)
        .with_state(Arc::new(Auth {
            kit,
            simple_kit: Arc::new(simple_kit),
            pool,
            origin,
            key,
            limit: limit(),
            requests: limit(),
            confirmations: limit(),
            invite_starts: limit(),
            invite_completions: limit(),
            exports: limit(),
            erasures: limit(),
            uploads: limit(),
        })))
}

async fn effective_brand(auth: &Auth, headers: &HeaderMap) -> Result<BrandOverride, StatusCode> {
    let hash = session_hash(headers).ok();
    brand::effective(&auth.pool, hash.as_ref())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

async fn theme_css(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let overrides = effective_brand(&auth, &headers).await?;
    let css = auth
        .kit
        .theme_css(overrides.accent_colour.as_deref())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Bytes::from(css),
    )
        .into_response())
}

/// The one script of the board (decision 0039): drag and drop over forms that already work
/// without it. Static, served from this origin, never built from data.
async fn board_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        include_str!("board.js"),
    )
        .into_response()
}

async fn favicon(state: State<Arc<Auth>>, headers: HeaderMap) -> Result<Response, StatusCode> {
    let response = logo_png(state, headers).await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok((
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "no-store")],
        )
            .into_response());
    }
    Ok(response)
}

async fn logo_png(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let overrides = effective_brand(&auth, &headers).await?;
    let Some(bytes) = auth.kit.effective_logo(Some(&overrides)) else {
        return Ok((StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response());
    };
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Bytes::copy_from_slice(bytes),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    email: String,
    password: String,
    code: String,
}

fn same_origin(headers: &HeaderMap, expected: &str) -> Result<(), StatusCode> {
    let mut values = headers.get_all(header::ORIGIN).iter();
    if values.next().is_some_and(|v| v == expected) && values.next().is_none() {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

fn cookie(value: &str, seconds: u32) -> Response {
    let mut header = HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={seconds}"
    ))
    .expect("hex token");
    header.set_sensitive(true);
    (
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, header),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response()
}

fn failure(error: ActionError) -> StatusCode {
    match error {
        ActionError::Storage => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::UNAUTHORIZED,
    }
}

fn plugin_failure(error: ActionError) -> StatusCode {
    match error {
        ActionError::Storage => StatusCode::SERVICE_UNAVAILABLE,
        ActionError::PluginDisabled => StatusCode::NOT_FOUND,
        ActionError::Invalid | ActionError::Refused(_) => StatusCode::BAD_REQUEST,
        ActionError::Conflict => StatusCode::CONFLICT,
        _ => StatusCode::FORBIDDEN,
    }
}

fn session_hash(headers: &HeaderMap) -> Result<[u8; 32], StatusCode> {
    sessions::digest(token(headers)?).map_err(failure)
}

async fn menu(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Result<Response, StatusCode> {
    let hash = session_hash(&headers)?;
    let ids = plugins::menu(&Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    })
    .await
    .map_err(plugin_failure)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(ids)).into_response())
}

async fn plugin(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let hash = session_hash(&headers)?;
    plugins::route(
        &Ctx {
            pool: &auth.pool,
            session_hash: &hash,
        },
        &id,
    )
    .await
    .map_err(plugin_failure)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(id)).into_response())
}

async fn toggle(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<plugins::Switch>, FormRejection>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let hash = session_hash(&headers)?;
    let Form(input) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    match actions::run::<plugins::Toggle>(
        &Ctx {
            pool: &auth.pool,
            session_hash: &hash,
        },
        input,
    )
    .await
    {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(ActionError::Dependencies(ids)) => {
            Ok((StatusCode::CONFLICT, Json(ids)).into_response())
        }
        Err(error) => Err(plugin_failure(error)),
    }
}

async fn sign_in(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<Credentials>, FormRejection>,
) -> Result<(Response, &'static str), StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let Form(input) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    let password = Zeroizing::new(input.password);
    let code = Zeroizing::new(input.code);
    if !auth
        .limit
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .allow(Instant::now(), peer.ip(), &input.email)
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let token = sessions::sign_in(&auth.pool, &auth.key, &input.email, password, code)
        .await
        .map_err(failure)?;
    let destination = match sessions::digest(&token) {
        _ if look_cookies(&headers).simple => "/menu",
        Ok(hash) if sessions::admin_rights(&auth.pool, &hash).await.settings => "/settings/region",
        _ => "/menu",
    };
    Ok((cookie(&token, 28800), destination))
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, StatusCode> {
    let mut found = None;
    for raw in headers.get_all(header::COOKIE) {
        for part in raw
            .to_str()
            .map_err(|_| StatusCode::BAD_REQUEST)?
            .split(';')
        {
            if let Some((cookie_name, value)) = part.trim().split_once('=')
                && cookie_name == name
                && found.replace(value).is_some()
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
    }
    Ok(found)
}

fn token(headers: &HeaderMap) -> Result<&str, StatusCode> {
    cookie_value(headers, COOKIE)?.ok_or(StatusCode::UNAUTHORIZED)
}

/// How this browser asked to see the pages. Whether the person may use the simple view is
/// decided when a page is drawn.
pub(super) fn look_cookies(headers: &HeaderMap) -> shell::Look {
    let value = |name| cookie_value(headers, name).ok().flatten();
    shell::Look {
        theme: value(THEME_COOKIE).and_then(shell::Theme::from_value),
        simple: value(SIMPLE_COOKIE) == Some("on"),
        rights: Default::default(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeForm {
    theme: String,
    next: Option<String>,
}

fn safe_return_path(next: Option<&str>) -> &str {
    match next {
        Some(path)
            if path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains('\\')
                && path.len() <= 128
                && !path
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace()) =>
        {
            path
        }
        _ => "/menu",
    }
}

async fn switch_theme(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<ThemeForm>, FormRejection>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let hash = session_hash(&headers)?;
    plugins::menu(&Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    })
    .await
    .map_err(failure)?;
    let Form(input) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    let theme = shell::Theme::from_value(&input.theme).ok_or(StatusCode::BAD_REQUEST)?;
    let target = safe_return_path(input.next.as_deref());
    let cookie = HeaderValue::from_str(&format!(
        "{THEME_COOKIE}={}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000",
        theme.as_str()
    ))
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let location = HeaderValue::from_str(target).map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok((
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimpleForm {
    simple: String,
}

/// Turn the owner's simple view on or off for this browser, then show the menu it changes.
async fn switch_simple(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<SimpleForm>, FormRejection>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let hash = session_hash(&headers)?;
    if !sessions::admin_rights(&auth.pool, &hash).await.owner {
        return Err(StatusCode::FORBIDDEN);
    }
    let Form(input) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    let seconds = match input.simple.as_str() {
        "on" => 31_536_000,
        "off" => 0,
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let cookie = HeaderValue::from_str(&format!(
        "{SIMPLE_COOKIE}={}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={seconds}",
        input.simple
    ))
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, HeaderValue::from_static("/menu")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response())
}

async fn sign_out(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    sessions::sign_out(&auth.pool, token(&headers)?)
        .await
        .map_err(failure)?;
    Ok(screens::redirect_if_html(
        &headers,
        cookie("", 0),
        "/sign-in",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_are_temporary_and_normalised() {
        let mut attempts = Attempts {
            key: [1; 32],
            window: VecDeque::new(),
        };
        let now = Instant::now();
        let ip = IpAddr::from([127, 0, 0, 1]);
        for _ in 0..8 {
            assert!(attempts.allow(now, ip, "A@EXAMPLE.INVALID"));
        }
        assert!(!attempts.allow(now, ip, " a@example.invalid "));
        for n in 0..52 {
            assert!(attempts.allow(now, ip, &n.to_string()));
        }
        assert!(!attempts.allow(now, ip, "next"));
        assert!(attempts.allow(now + Duration::from_secs(60), ip, "next"));
    }

    #[test]
    fn duplicate_origins_and_cookies_are_denied() {
        let mut headers = HeaderMap::new();
        let origin = "https://test.invalid";
        assert!(same_origin(&headers, origin).is_err());
        headers.append(header::ORIGIN, HeaderValue::from_static(origin));
        assert!(same_origin(&headers, origin).is_ok());
        headers.append(header::ORIGIN, HeaderValue::from_static(origin));
        assert!(same_origin(&headers, origin).is_err());
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("__Host-session=a; __Host-session=b"),
        );
        assert_eq!(token(&headers), Err(StatusCode::BAD_REQUEST));
    }
}

fn csv_row(fields: &[String]) -> String {
    backbone_core::csv::row(fields)
}

fn csv_file(headers: &[&str], rows: Vec<Vec<String>>) -> Vec<u8> {
    let mut output = backbone_core::csv::row(headers);
    for row in rows {
        output.push_str(&csv_row(&row));
    }
    output.into_bytes()
}

fn password_reset_csv_files(
    resets: &[actions::gdpr::PasswordResetMetadata],
    history: &[actions::gdpr::PasswordResetStatus],
) -> Vec<(&'static str, Vec<u8>)> {
    let reset_rows = resets
        .iter()
        .map(|row| {
            vec![
                row.requested_at.clone(),
                row.updated_at.clone(),
                row.expires_at.clone(),
                row.request_status.clone(),
                row.delivery_status.clone(),
            ]
        })
        .collect();
    let history_rows = history
        .iter()
        .map(|row| vec![row.occurred_at.clone(), row.status.clone()])
        .collect();
    vec![
        (
            "password_resets.csv",
            csv_file(
                &[
                    "requested_at",
                    "updated_at",
                    "expires_at",
                    "request_status",
                    "delivery_status",
                ],
                reset_rows,
            ),
        ),
        (
            "password_reset_history.csv",
            csv_file(&["occurred_at", "status"], history_rows),
        ),
    ]
}

fn push_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

/// Build a standards-compliant ZIP using the store method; exports are intentionally small.
fn zip_store(files: Vec<(&str, Vec<u8>)>) -> Result<Vec<u8>, StatusCode> {
    if files.len() > u16::MAX as usize {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let entry_count = files.len() as u16;
    let mut output = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let name = name.as_bytes();
        let name_len = u16::try_from(name.len()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let size = u32::try_from(data.len()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let offset = u32::try_from(output.len()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let crc = crc32fast::hash(&data);

        push_u32(&mut output, 0x0403_4b50);
        push_u16(&mut output, 20);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0x0021);
        push_u32(&mut output, crc);
        push_u32(&mut output, size);
        push_u32(&mut output, size);
        push_u16(&mut output, name_len);
        push_u16(&mut output, 0);
        output.extend_from_slice(name);
        output.extend_from_slice(&data);

        push_u32(&mut directory, 0x0201_4b50);
        push_u16(&mut directory, 20);
        push_u16(&mut directory, 20);
        push_u16(&mut directory, 0);
        push_u16(&mut directory, 0);
        push_u16(&mut directory, 0);
        push_u16(&mut directory, 0x0021);
        push_u32(&mut directory, crc);
        push_u32(&mut directory, size);
        push_u32(&mut directory, size);
        push_u16(&mut directory, name_len);
        push_u16(&mut directory, 0);
        push_u16(&mut directory, 0);
        push_u16(&mut directory, 0);
        push_u16(&mut directory, 0);
        push_u32(&mut directory, 0);
        push_u32(&mut directory, offset);
        directory.extend_from_slice(name);
    }

    let directory_offset =
        u32::try_from(output.len()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let directory_size =
        u32::try_from(directory.len()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    output.extend_from_slice(&directory);
    push_u32(&mut output, 0x0605_4b50);
    push_u16(&mut output, 0);
    push_u16(&mut output, 0);
    push_u16(&mut output, entry_count);
    push_u16(&mut output, entry_count);
    push_u32(&mut output, directory_size);
    push_u32(&mut output, directory_offset);
    push_u16(&mut output, 0);
    Ok(output)
}

/// Allow a download only if this session and this address are not asking too
/// often. The session hash stands in for the account in the shared window.
fn export_allowed(auth: &Auth, peer: SocketAddr, hash: &[u8; 32]) -> Result<(), StatusCode> {
    if auth
        .exports
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .allow(Instant::now(), peer.ip(), &hex::encode(hash))
    {
        Ok(())
    } else {
        Err(StatusCode::TOO_MANY_REQUESTS)
    }
}

/// Counts one upload against the session's allowance (eight a minute).
fn upload_allowed(auth: &Auth, peer: SocketAddr, hash: &[u8; 32]) -> Result<(), StatusCode> {
    if auth
        .uploads
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .allow(Instant::now(), peer.ip(), &hex::encode(hash))
    {
        Ok(())
    } else {
        Err(StatusCode::TOO_MANY_REQUESTS)
    }
}

async fn download_processing_register(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    register_download(
        auth,
        peer,
        headers,
        "text/csv; charset=utf-8",
        "processing-register.csv",
        |ctx| Box::pin(async move { processing::export_csv(&ctx).await.map(String::into_bytes) }),
    )
    .await
}

async fn download_breach_register(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    register_download(
        auth,
        peer,
        headers,
        "text/csv; charset=utf-8",
        "breach-register.csv",
        |ctx| Box::pin(async move { breach::export_csv(&ctx).await.map(String::into_bytes) }),
    )
    .await
}

async fn download_breach_register_pdf(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let kit = Arc::clone(&auth.kit);
    register_download(
        auth,
        peer,
        headers,
        "application/pdf",
        "breach-register.pdf",
        move |ctx| Box::pin(async move { breach::export_pdf(&ctx, &kit).await }),
    )
    .await
}

async fn download_dpia_register(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    register_download(
        auth,
        peer,
        headers,
        "text/csv; charset=utf-8",
        "dpia-register.csv",
        |ctx| Box::pin(async move { dpia::export_csv(&ctx).await.map(String::into_bytes) }),
    )
    .await
}

type DownloadFuture<'a> =
    std::pin::Pin<Box<dyn Future<Output = Result<Vec<u8>, ActionError>> + Send + 'a>>;

/// One rate-limited, no-store download for a company register.
async fn register_download(
    auth: Arc<Auth>,
    peer: SocketAddr,
    headers: HeaderMap,
    content_type: &'static str,
    filename: &'static str,
    export: impl for<'a> FnOnce(Ctx<'a>) -> DownloadFuture<'a>,
) -> Response {
    let hash = match session_hash(&headers) {
        Ok(hash) => hash,
        Err(status) => return status.into_response(),
    };
    if let Err(status) = export_allowed(&auth, peer, &hash) {
        return screens::export_refused(auth, status).await;
    }
    let body = export(Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    })
    .await
    .map_err(|error| match error {
        ActionError::Denied => StatusCode::FORBIDDEN,
        ActionError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ActionError::Storage => StatusCode::SERVICE_UNAVAILABLE,
        ActionError::Invalid => StatusCode::BAD_REQUEST,
        _ => StatusCode::FORBIDDEN,
    });
    match body {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, content_type.to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                ),
                (header::CACHE_CONTROL, "no-store".to_owned()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            ],
            bytes,
        )
            .into_response(),
        Err(StatusCode::PAYLOAD_TOO_LARGE) => {
            screens::export_refused(auth, StatusCode::PAYLOAD_TOO_LARGE).await
        }
        Err(status) => status.into_response(),
    }
}

async fn download_export(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let hash = match session_hash(&headers) {
        Ok(hash) => hash,
        Err(status) => return status.into_response(),
    };
    if let Err(status) = export_allowed(&auth, peer, &hash) {
        return screens::export_refused(auth, status).await;
    }
    let data = actions::gdpr::export(&Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    })
    .await;
    export_result(auth, data, StatusCode::UNAUTHORIZED).await
}

/// Turn an export result into the archive, or into a status the caller can act on.
async fn export_result(
    auth: Arc<Auth>,
    data: Result<actions::gdpr::PersonExport, ActionError>,
    denied: StatusCode,
) -> Response {
    match data {
        Ok(data) => match export_archive(&data) {
            Ok(archive) => export_response(archive),
            Err(status) => status.into_response(),
        },
        Err(ActionError::TooLarge) => {
            screens::export_refused(auth, StatusCode::PAYLOAD_TOO_LARGE).await
        }
        Err(ActionError::Denied) => denied.into_response(),
        Err(ActionError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(ActionError::Invalid) => StatusCode::BAD_REQUEST.into_response(),
        Err(ActionError::Storage) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => StatusCode::FORBIDDEN.into_response(),
    }
}

/// The JSON and CSV archive both exports share, so they cannot drift.
fn export_archive(data: &actions::gdpr::PersonExport) -> Result<Vec<u8>, StatusCode> {
    let json = serde_json::to_vec_pretty(data).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let person = &data.person;
    let credential_rows = data
        .credential
        .iter()
        .map(|row| vec![row.created_at.clone(), row.password_updated_at.clone()])
        .collect();
    let authenticator_rows = data
        .authenticator
        .iter()
        .map(|row| vec![row.enrolled_at.clone(), row.updated_at.clone()])
        .collect();
    let mut files = vec![
        ("personal-data.json", json),
        (
            "person.csv",
            csv_file(
                &[
                    "id",
                    "name",
                    "email",
                    "status",
                    "locale",
                    "created_at",
                    "updated_at",
                ],
                vec![vec![
                    person.id.clone(),
                    person.name.clone(),
                    person.email.clone(),
                    person.status.clone(),
                    person.locale.clone().unwrap_or_default(),
                    person.created_at.clone(),
                    person.updated_at.clone(),
                ]],
            ),
        ),
        (
            "company.csv",
            csv_file(
                &[
                    "id",
                    "name",
                    "country",
                    "locale",
                    "timezone",
                    "currency",
                    "week_start",
                ],
                vec![vec![
                    data.company.id.clone(),
                    data.company.name.clone(),
                    data.company.country.clone(),
                    data.company.locale.clone(),
                    data.company.timezone.clone(),
                    data.company.currency.clone(),
                    data.company.week_start.clone(),
                ]],
            ),
        ),
        (
            "credentials.csv",
            csv_file(&["created_at", "password_updated_at"], credential_rows),
        ),
        (
            "authenticator.csv",
            csv_file(&["enrolled_at", "updated_at"], authenticator_rows),
        ),
        (
            "roles.csv",
            csv_file(
                &["role_id", "role_name", "superadmin", "joined_at"],
                data.roles
                    .iter()
                    .map(|row| {
                        vec![
                            row.role_id.clone(),
                            row.role_name.clone(),
                            row.superadmin.clone(),
                            row.joined_at.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "teams.csv",
            csv_file(
                &[
                    "team_id",
                    "team_name",
                    "relationship",
                    "archived",
                    "joined_at",
                ],
                data.teams
                    .iter()
                    .map(|row| {
                        vec![
                            row.team_id.clone(),
                            row.team_name.clone(),
                            row.relationship.clone(),
                            row.archived.clone(),
                            row.joined_at.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "groups.csv",
            csv_file(
                &["group_id", "group_name", "joined_at"],
                data.groups
                    .iter()
                    .map(|row| {
                        vec![
                            row.group_id.clone(),
                            row.group_name.clone(),
                            row.joined_at.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "permissions.csv",
            csv_file(
                &[
                    "source_kind",
                    "source_name",
                    "capability",
                    "scope",
                    "granted_at",
                ],
                data.permissions
                    .iter()
                    .map(|row| {
                        vec![
                            row.source_kind.clone(),
                            row.source_name.clone(),
                            row.capability.clone(),
                            row.scope.clone(),
                            row.granted_at.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "sessions.csv",
            csv_file(
                &["created_at", "expires_at", "active"],
                data.sessions
                    .iter()
                    .map(|row| {
                        vec![
                            row.created_at.clone(),
                            row.expires_at.clone(),
                            row.active.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "events.csv",
            csv_file(
                &["id", "kind", "occurred_at", "processed_at", "relationship"],
                data.events
                    .iter()
                    .map(|row| {
                        vec![
                            row.id.clone(),
                            row.kind.clone(),
                            row.occurred_at.clone(),
                            row.processed_at.clone().unwrap_or_default(),
                            row.relationship.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "activity.csv",
            csv_file(
                &["id", "action", "occurred_at", "relationship"],
                data.activity
                    .iter()
                    .map(|row| {
                        vec![
                            row.id.clone(),
                            row.action.clone(),
                            row.occurred_at.clone(),
                            row.relationship.clone(),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "consents.csv",
            csv_file(
                &[
                    "id",
                    "purpose",
                    "source",
                    "given_at",
                    "withdrawn_at",
                    "anonymized_at",
                ],
                data.consents
                    .iter()
                    .map(|row| {
                        vec![
                            row.id.clone(),
                            row.purpose.clone(),
                            row.source.clone(),
                            row.given_at.clone(),
                            row.withdrawn_at.clone().unwrap_or_default(),
                            row.anonymized_at.clone().unwrap_or_default(),
                        ]
                    })
                    .collect(),
            ),
        ),
    ];
    files.extend(password_reset_csv_files(
        &data.password_resets,
        &data.password_reset_history,
    ));
    zip_store(files)
}

fn export_response(archive: Vec<u8>) -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/zip"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"personal-data-export.zip\""),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        archive,
    )
        .into_response()
}

/// An administrator exports a person who cannot sign in themselves.
async fn download_export_admin(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let hash = match session_hash(&headers) {
        Ok(hash) => hash,
        Err(status) => return status.into_response(),
    };
    let Ok(target) = id.parse() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Err(status) = export_allowed(&auth, peer, &hash) {
        return screens::export_refused(auth, status).await;
    }
    let data = actions::gdpr::export_admin(
        &Ctx {
            pool: &auth.pool,
            session_hash: &hash,
        },
        target,
    )
    .await;
    export_result(auth, data, StatusCode::FORBIDDEN).await
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn exports_are_throttled_per_session_and_a_second_session_is_unaffected() {
        let mut attempts = Attempts {
            key: [3; 32],
            window: VecDeque::new(),
        };
        let now = Instant::now();
        let ip: IpAddr = "192.0.2.10".parse().unwrap();
        let first = hex::encode([1u8; 32]);
        let second = hex::encode([2u8; 32]);
        for _ in 0..8 {
            assert!(attempts.allow(now, ip, &first));
        }
        assert!(!attempts.allow(now, ip, &first), "ninth in a minute");
        assert!(attempts.allow(now, ip, &second), "another session");
        assert!(attempts.allow(now + Duration::from_secs(60), ip, &first));
    }

    #[test]
    fn csv_fields_escape_quotes_and_commas() {
        let bytes = csv_file(&["name"], vec![vec!["A, \"B\"".to_owned()]]);
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "\"name\"\r\n\"A, \"\"B\"\"\"\r\n"
        );
    }

    #[test]
    fn csv_cells_cannot_start_a_formula() {
        let bytes = csv_file(
            &["name"],
            vec![vec!["=HYPERLINK(\"http://example.invalid\")".to_owned()]],
        );
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "\"name\"\r\n\"'=HYPERLINK(\"\"http://example.invalid\"\")\"\r\n"
        );
    }

    #[test]
    fn reset_metadata_is_serialized_to_json_without_internal_fields() {
        let data = actions::gdpr::PersonExport {
            exported_at: "2026-12-14T12:00:00Z".to_owned(),
            person: actions::gdpr::Person {
                id: "person-1".to_owned(),
                name: "Fixture".to_owned(),
                email: "person@example.invalid".to_owned(),
                status: "active".to_owned(),
                locale: None,
                created_at: "2026-12-01T00:00:00Z".to_owned(),
                updated_at: "2026-12-01T00:00:00Z".to_owned(),
            },
            company: actions::gdpr::Company {
                id: "company-1".to_owned(),
                name: "Fixture".to_owned(),
                country: "GB".to_owned(),
                locale: "en-GB".to_owned(),
                timezone: "UTC".to_owned(),
                currency: "GBP".to_owned(),
                week_start: "1".to_owned(),
            },
            credential: None,
            authenticator: None,
            roles: vec![],
            teams: vec![],
            groups: vec![],
            permissions: vec![],
            sessions: vec![],
            events: vec![],
            activity: vec![],
            consents: vec![],
            password_resets: vec![actions::gdpr::PasswordResetMetadata {
                requested_at: "2026-12-14T12:00:00Z".to_owned(),
                updated_at: "2026-12-14T12:01:00Z".to_owned(),
                expires_at: "2026-12-14T12:15:00Z".to_owned(),
                request_status: "active".to_owned(),
                delivery_status: "delivered".to_owned(),
            }],
            password_reset_history: vec![actions::gdpr::PasswordResetStatus {
                occurred_at: "2026-12-14T12:01:00Z".to_owned(),
                status: "delivered".to_owned(),
            }],
        };
        let json = serde_json::to_string(&data).unwrap();
        for field in [
            "password_resets",
            "password_reset_history",
            "requested_at",
            "expires_at",
            "delivery_status",
            "delivered",
        ] {
            assert!(json.contains(field), "JSON is missing {field}");
        }
        for secret in [
            "code_digest",
            "outbox_enc",
            "lease",
            "attempts",
            "next_attempt",
            "ciphertext",
        ] {
            assert!(
                !json.contains(secret),
                "JSON contains internal field {secret}"
            );
        }
    }

    #[test]
    fn reset_csv_files_are_added_to_zip_without_internal_reset_material() {
        let resets = vec![actions::gdpr::PasswordResetMetadata {
            requested_at: "2026-12-14T12:00:00Z".to_owned(),
            updated_at: "2026-12-14T12:01:00Z".to_owned(),
            expires_at: "2026-12-14T12:15:00Z".to_owned(),
            request_status: "active".to_owned(),
            delivery_status: "delivered".to_owned(),
        }];
        let history = vec![
            actions::gdpr::PasswordResetStatus {
                occurred_at: "2026-12-14T12:00:00Z".to_owned(),
                status: "requested".to_owned(),
            },
            actions::gdpr::PasswordResetStatus {
                occurred_at: "2026-12-14T12:01:00Z".to_owned(),
                status: "delivered".to_owned(),
            },
        ];
        let archive = zip_store(password_reset_csv_files(&resets, &history)).unwrap();
        let contains = |value: &str| {
            archive
                .windows(value.len())
                .any(|window| window == value.as_bytes())
        };
        for value in [
            "password_resets.csv",
            "password_reset_history.csv",
            "\"requested_at\",\"updated_at\",\"expires_at\",\"request_status\",\"delivery_status\"",
            "\"occurred_at\",\"status\"",
            "delivery_status",
            "delivered",
        ] {
            assert!(contains(value), "ZIP is missing {value}");
        }
        for secret in [
            "RESET_CODE_SENTINEL",
            "RESET_DIGEST_SENTINEL",
            "RESET_LEASE_SENTINEL",
            "RESET_CIPHERTEXT_SENTINEL",
            "code_digest",
            "outbox_enc",
            "lease",
            "attempts",
            "next_attempt",
        ] {
            assert!(!contains(secret), "ZIP contains internal value {secret}");
        }
    }
}
