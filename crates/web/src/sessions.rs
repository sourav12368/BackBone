use axum::{
    Form, Json, Router,
    extract::Path,
    extract::{ConnectInfo, DefaultBodyLimit, State, rejection::FormRejection},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
    routing::post,
};
use backbone_core::{
    actions::{self, ActionError, Ctx, plugins, sessions},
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
mod screens;

struct Auth {
    kit: Arc<backbone_core::brand::Kit>,
    pool: PgPool,
    origin: String,
    key: Zeroizing<[u8; 32]>,
    limit: Mutex<Attempts>,
    requests: Mutex<Attempts>,
    confirmations: Mutex<Attempts>,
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
    let mut salt = [0; 32];
    getrandom::fill(&mut salt).map_err(|_| invalid())?;
    let limit = || {
        Mutex::new(Attempts {
            key: salt,
            window: VecDeque::new(),
        })
    };
    Ok(Router::new()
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
        .route("/sign-out", post(sign_out))
        .layer(DefaultBodyLimit::max(8192))
        .with_state(Arc::new(Auth {
            kit,
            pool,
            origin,
            key,
            limit: limit(),
            requests: limit(),
            confirmations: limit(),
        })))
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
        ActionError::Invalid => StatusCode::BAD_REQUEST,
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
) -> Result<Response, StatusCode> {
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
    Ok(cookie(&token, 28800))
}

fn token(headers: &HeaderMap) -> Result<&str, StatusCode> {
    let mut found = None;
    for raw in headers.get_all(header::COOKIE) {
        for part in raw
            .to_str()
            .map_err(|_| StatusCode::BAD_REQUEST)?
            .split(';')
        {
            if let Some((COOKIE, value)) = part.trim().split_once('=')
                && found.replace(value).is_some()
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
    }
    found.ok_or(StatusCode::UNAUTHORIZED)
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
