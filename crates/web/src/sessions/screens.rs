use super::*;
use axum::{body::Body, http::Request};
use backbone_core::{
    actions::settings::{self, Regional},
    brand::Kit,
};
use leptos::prelude::*;

fn html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"))
}

pub(super) fn redirect_if_html(
    headers: &HeaderMap,
    mut response: Response,
    path: &'static str,
) -> Response {
    if html(headers) {
        *response.status_mut() = StatusCode::SEE_OTHER;
        response
            .headers_mut()
            .insert(header::LOCATION, HeaderValue::from_static(path));
    }
    response
}

#[derive(Clone)]
enum Page {
    Login(Option<&'static str>),
    Reset(bool, bool),
    Region(Regional, bool),
    Consent(
        Vec<backbone_core::actions::consent::ConsentRecord>,
        Option<&'static str>,
    ),
    Error(&'static str),
}

/// Show a stored slug as words: `payroll_provider` reads as `Payroll provider`.
fn plain(value: &str) -> String {
    let words = value.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Show the stored capture method in words, falling back to the slug itself.
fn source_text(kit: &Kit, source: &str) -> String {
    kit.text(&format!("consent-source-{source}"))
        .unwrap_or_else(|_| plain(source))
}

/// A date part of a stored timestamp, so a person reads a day, not microseconds.
fn date(value: &str) -> &str {
    value.get(..10).unwrap_or(value)
}

fn document(kit: &Kit, page: Page) -> impl IntoView + use<> {
    // A missing label renders blank in production, so it fails loudly in debug and test
    // builds, where `every_screen_renders_with_every_label_present` renders each page.
    let t = |key: &str| {
        kit.text(key).unwrap_or_else(|_| {
            debug_assert!(false, "missing label: {key}");
            String::new()
        })
    };
    let title = match page {
        Page::Login(_) => t("sign-in"),
        Page::Reset(..) => t("reset-title"),
        Page::Region(..) => t("regional"),
        Page::Consent(..) => t("consent-title"),
        Page::Error(_) => t("unavailable"),
    };
    let signed_in = matches!(page, Page::Region(..) | Page::Consent(..));
    let brand = kit.name.clone();
    let content=match page {
        Page::Login(error)=>view!{
            <p class="text-base-content/80">{t("sign-in-info")}</p>
            {error.map(|key|view!{<p role="alert" class="alert alert-error">{t(key)}</p>})}
            <form action="/sign-in" method="post" class="grid gap-5">
                <label class="grid gap-2 text-sm font-semibold">{t("email")}
                    <input class="input w-full" name="email" type="email" autocomplete="username" maxlength="254" required/>
                </label>
                <label class="grid gap-2 text-sm font-semibold">{t("password")}
                    <input class="input w-full" name="password" type="password" autocomplete="current-password" required/>
                </label>
                <label class="grid gap-2 text-sm font-semibold">{t("authenticator-code")}
                    <input class="input w-full tracking-widest" name="code" inputmode="numeric" autocomplete="one-time-code" minlength="6" maxlength="6" pattern="[0-9]{6}" required/>
                    <span class="font-normal text-base-content/80">{t("code-hint")}</span>
                </label>
                <button class="btn btn-primary w-full" type="submit">{t("sign-in")}</button>
            </form>
            <a class="link link-primary" href="/password-reset">{t("forgot")}</a>
        }.into_any(),
        Page::Reset(confirm,failed)=>view!{
            <p>{t(if confirm {"reset-info"} else {"reset-request"})}</p>
            {failed.then(||view!{<p role="alert">{t("reset-error")}</p>})}
            <form method="post" class="grid gap-5" action=if confirm {"/password-reset/confirm"} else {"/password-reset"}>
                <label class="grid gap-2">{t("email")}<input class="input w-full" type="email" autocomplete="username" name="email" maxlength="254" required/></label>
                {confirm.then(||view!{
                    <label class="grid gap-2">{t("reset-code")}<input class="input w-full" name="code" autocomplete="off" maxlength="32" required/></label>
                    <label class="grid gap-2">{t("authenticator-code")}<input class="input w-full" name="totp" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" required/></label>
                    <label class="grid gap-2">{t("new-password")}<input class="input w-full" name="password" type="password" autocomplete="new-password" minlength="15" maxlength="256" required/></label>
                })}
                <button class="btn btn-primary" type="submit">{t(if confirm {"reset-title"} else {"reset-send"})}</button>
            </form>
            <a class="link link-primary" href="/sign-in">{t("sign-in")}</a>
        }.into_any(),
        Page::Region(current,saved)=>{
            let zones=settings::ZONES.iter().map(|&zone|view!{
                <option value=zone selected={zone==current.timezone}>{zone.replace('_'," ")}</option>
            }).collect_view();
            let days=(1..=7).map(|day|view!{
                <option value=day.to_string() selected={day==current.week_start}>{t(&format!("day-{day}"))}</option>
            }).collect_view();
            view!{
                <p class="text-base-content/80">{t("regional-info")}</p>
                {saved.then(||view!{<p role="status" class="alert alert-success">{t("saved")}</p>})}
                <form action="/settings/region" method="post" class="grid gap-5">
                    <label class="grid gap-2 text-sm font-semibold">{t("language")}
                        <select name="locale" class="select w-full"><option value="en-GB">{t("english-gb")}</option></select>
                    </label>
                    <label class="grid gap-2 text-sm font-semibold">{t("time-zone")}
                        <select name="timezone" class="select w-full">{zones}</select>
                    </label>
                    <label class="grid gap-2 text-sm font-semibold">{t("currency")}
                        <select name="currency" class="select w-full">
                            <option value="GBP" selected={current.currency=="GBP"}>{t("gbp")}</option>
                            <option value="EUR" selected={current.currency=="EUR"}>{t("eur")}</option>
                        </select>
                    </label>
                    <label class="grid gap-2 text-sm font-semibold">{t("week-start")}
                        <select name="week_start" class="select w-full">{days}</select>
                    </label>
                    <button class="btn btn-primary w-full" type="submit">{t("save")}</button>
                </form>
            }.into_any()
        },
        Page::Consent(records,message)=>{
            let rows=records.iter().map(|record|view!{
                <li class="rounded-box border border-base-300 p-4">
                    <p class="font-semibold wrap-anywhere">{plain(&record.purpose)}</p>
                    <dl class="mt-2 grid gap-1 text-sm text-base-content/80">
                        <div class="flex flex-wrap gap-x-2">
                            <dt class="font-semibold">{t("consent-source")}</dt>
                            <dd>{source_text(kit, &record.source)}</dd>
                        </div>
                        <div class="flex flex-wrap gap-x-2">
                            <dt class="font-semibold">{t("consent-notice-version")}</dt>
                            <dd>{record.notice_version.clone()}</dd>
                        </div>
                        <div class="flex flex-wrap gap-x-2">
                            <dt class="font-semibold">{t("consent-given")}</dt>
                            <dd>{date(&record.given_at).to_owned()}</dd>
                        </div>
                        {record.withdrawn_at.as_ref().map(|at|view!{
                            <div class="flex flex-wrap gap-x-2">
                                <dt class="font-semibold">{t("consent-withdrawn")}</dt>
                                <dd>{date(at).to_owned()}</dd>
                            </div>
                        })}
                    </dl>
                </li>
            }).collect_view();
            view!{
                <p class="text-base-content/80">{t("consent-info")}</p>
                {message.map(|key|view!{<p role="status" class="alert alert-success">{t(key)}</p>})}
                {records.is_empty().then(||view!{<p class="text-base-content/80">{t("consent-empty")}</p>})}
                <ul class="grid gap-3">{rows}</ul>
                <form action="/gdpr/consent" method="post" class="grid gap-4">
                    <h2 class="text-xl font-semibold">{t("consent-give")}</h2>
                    <label class="grid gap-2 text-sm font-semibold">{t("consent-purpose")}
                        <input class="input w-full" name="purpose" maxlength="64" pattern="[a-z][a-z0-9_]*" required/>
                        <span class="font-normal text-base-content/80">{t("consent-purpose-hint")}</span>
                    </label>
                    <label class="grid gap-2 text-sm font-semibold">{t("consent-notice-version")}
                        <input class="input w-full" name="notice_version" maxlength="32" pattern="[a-z0-9][a-z0-9._-]*" required/>
                        <span class="font-normal text-base-content/80">{t("consent-notice-hint")}</span>
                    </label>
                    <button class="btn btn-primary w-full" type="submit">{t("consent-give")}</button>
                </form>
                <form action="/gdpr/consent/withdraw" method="post" class="grid gap-4">
                    <h2 class="text-xl font-semibold">{t("consent-withdraw")}</h2>
                    <label class="grid gap-2 text-sm font-semibold">{t("consent-purpose")}
                        <input class="input w-full" name="purpose" maxlength="64" pattern="[a-z][a-z0-9_]*" required/>
                    </label>
                    <button class="btn btn-secondary w-full" type="submit">{t("consent-withdraw")}</button>
                </form>
            }.into_any()
        },
        Page::Error(key)=>view!{
            <p role="alert">{t(key)}</p>
            <a class="link link-primary" href="/sign-in">{t("sign-in")}</a>
        }.into_any()
    };
    view! {
        <!DOCTYPE html>
        <html lang="en-GB">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width,initial-scale=1"/>
                <title>{title.clone()}" · "{brand.clone()}</title>
                <link rel="stylesheet" href="/assets/app.css"/>
                <link rel="stylesheet" href="/assets/theme.css"/>
            </head>
            <body class="min-h-screen bg-base-200 text-base-content">
                <main class="min-h-screen grid place-items-center p-4 sm:p-8">
                    <div class="card w-full max-w-4xl overflow-hidden shadow-xl bg-base-100 md:grid md:grid-cols-5">
                        <div class="relative flex flex-col justify-between gap-6 bg-neutral text-neutral-content p-6 md:p-10 md:col-span-2">
                            <div class="flex items-center justify-between gap-4">
                                {if kit.logo.is_some(){
                                    view!{<img class="max-h-12 max-w-full" src="/assets/logo.png" alt=brand/>}.into_any()
                                }else{
                                    view!{<span class="text-xl font-bold tracking-tight wrap-anywhere">{brand}</span>}.into_any()
                                }}
                                {signed_in.then(||view!{<form method="post" action="/sign-out"><button class="btn btn-ghost btn-sm" type="submit">{t("sign-out")}</button></form>})}
                            </div>
                            <svg aria-hidden="true" viewBox="0 0 240 230" class="hidden md:block w-full" fill="none" stroke="currentColor" stroke-width="1.4">
                                {(0..13).map(|n|view!{
                                    <rect x="56" y="30" width="128" height="170" rx="32" transform=format!("rotate({} 120 115)",n*7) opacity=format!("{}",0.25+n as f32*0.055)/>
                                }).collect_view()}
                            </svg>
                            <span class="hidden md:block text-sm">{t("vendor-credit")}</span>
                        </div>
                        <section class="card-body gap-6 p-6 sm:p-10 md:col-span-3">
                            <h1 class="text-3xl font-semibold tracking-tight">{title}</h1>
                            {content}
                        </section>
                    </div>
                </main>
            </body>
        </html>
    }
}

async fn render_document(kit: Arc<Kit>, page: Page) -> Response {
    // Direct handlers bypass the executor setup in Leptos route registration.
    let _ = any_spawner::Executor::init_tokio();
    leptos_axum::render_app_async(move || document(&kit, page.clone()))(Request::new(Body::empty()))
        .await
}

async fn render(auth: Arc<Auth>, page: Page, status: StatusCode) -> Response {
    let mut response = render_document(auth.kit.clone(), page).await;
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'none'; style-src 'self'; img-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"));
    response
}

/// Plain-worded page for a download that was refused for rate or size.
pub(super) async fn export_refused(auth: Arc<Auth>, status: StatusCode) -> Response {
    let key = if status == StatusCode::TOO_MANY_REQUESTS {
        "export-limited"
    } else {
        "export-too-large"
    };
    render(auth, Page::Error(key), status).await
}

pub(super) async fn login(State(auth): State<Arc<Auth>>) -> Response {
    render(auth, Page::Login(None), StatusCode::OK).await
}

pub(super) async fn authenticate(
    state: State<Arc<Auth>>,
    peer: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<Credentials>, FormRejection>,
) -> Response {
    match sign_in(state.clone(), peer, headers.clone(), form).await {
        Ok(response) => redirect_if_html(&headers, response, "/settings/region"),
        Err(status) if html(&headers) => {
            let key = if status == StatusCode::TOO_MANY_REQUESTS {
                "sign-in-limited"
            } else {
                "sign-in-failed"
            };
            render(state.0, Page::Login(Some(key)), status).await
        }
        Err(status) => status.into_response(),
    }
}

async fn settings_response(
    auth: Arc<Auth>,
    headers: HeaderMap,
    change: Option<Regional>,
) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let saved = change.is_some();
    let result = async {
        if let Some(input) = change {
            actions::run::<settings::Save>(&ctx, input).await?;
        }
        settings::read(&ctx).await
    }
    .await;
    match result {
        Ok(data) => render(auth, Page::Region(data, saved), StatusCode::OK).await,
        Err(error) => {
            let status = plugin_failure(error);
            let key = match status {
                StatusCode::FORBIDDEN => "access-denied",
                StatusCode::BAD_REQUEST => "settings-invalid",
                _ => "settings-retry",
            };
            render(auth, Page::Error(key), status).await
        }
    }
}

pub(super) async fn region(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    settings_response(auth, headers, None).await
}

pub(super) async fn save(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<Regional>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let Ok(Form(input)) = form else {
        return render(
            auth,
            Page::Error("settings-invalid"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    settings_response(auth, headers, Some(input)).await
}

fn consent_status(error: &ActionError) -> StatusCode {
    match error {
        ActionError::Invalid => StatusCode::BAD_REQUEST,
        ActionError::Conflict => StatusCode::CONFLICT,
        ActionError::NotFound => StatusCode::NOT_FOUND,
        ActionError::Denied => StatusCode::UNAUTHORIZED,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn consent_key(error: &ActionError) -> &'static str {
    match error {
        ActionError::Invalid => "consent-invalid",
        ActionError::Conflict => "consent-conflict",
        ActionError::NotFound => "consent-not-found",
        ActionError::Denied => "session-expired",
        _ => "consent-retry",
    }
}

/// Render the caller's own consent records, with an optional plain-worded notice.
async fn consent_response(
    auth: Arc<Auth>,
    headers: HeaderMap,
    message: Option<&'static str>,
    status: StatusCode,
) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::consent::list(&ctx).await {
        Ok(records) => render(auth, Page::Consent(records, message), status).await,
        Err(error) => {
            let key = consent_key(&error);
            render(auth, Page::Error(key), consent_status(&error)).await
        }
    }
}

pub(super) async fn consent(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    consent_response(auth, headers, None, StatusCode::OK).await
}

pub(super) async fn give_consent(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<actions::consent::ConsentInput>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let Ok(Form(input)) = form else {
        return consent_response(
            auth,
            headers,
            Some("consent-invalid"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::consent::record(&ctx, input).await {
        Ok(()) => consent_response(auth, headers, Some("consent-given-ok"), StatusCode::OK).await,
        Err(error) => {
            let key = consent_key(&error);
            let status = consent_status(&error);
            consent_response(auth, headers, Some(key), status).await
        }
    }
}

pub(super) async fn withdraw_consent(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<actions::consent::WithdrawInput>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let Ok(Form(input)) = form else {
        return consent_response(
            auth,
            headers,
            Some("consent-invalid"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::consent::withdraw(&ctx, input).await {
        Ok(()) => {
            consent_response(auth, headers, Some("consent-withdrawn-ok"), StatusCode::OK).await
        }
        Err(error) => {
            let key = consent_key(&error);
            let status = consent_status(&error);
            consent_response(auth, headers, Some(key), status).await
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Address {
    email: String,
}
#[derive(Deserialize)]
pub(super) struct Change {
    email: String,
    code: String,
    totp: String,
    password: String,
}

pub(super) async fn forgot(State(auth): State<Arc<Auth>>) -> Response {
    render(auth, Page::Reset(false, false), StatusCode::OK).await
}
pub(super) async fn confirm(State(auth): State<Arc<Auth>>) -> Response {
    render(auth, Page::Reset(true, false), StatusCode::OK).await
}
pub(super) async fn request_code(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(input): Form<Address>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    let allowed = auth
        .requests
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .allow(Instant::now(), peer.ip(), &input.email);
    if allowed && input.email.len() <= 254 {
        let _ = actions::reset::request(&auth.pool, &auth.key, &input.email).await;
    }
    tokio::time::sleep_until(deadline).await;
    Ok(axum::response::Redirect::to("/password-reset/confirm").into_response())
}
pub(super) async fn change(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(input): Form<Change>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let allowed = auth
        .confirmations
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .allow(Instant::now(), peer.ip(), &input.email);
    if allowed
        && actions::reset::complete(
            &auth.pool,
            &auth.key,
            &input.email,
            Zeroizing::new(input.code),
            Zeroizing::new(input.totp),
            Zeroizing::new(input.password),
        )
        .await
        .is_ok()
    {
        return Ok(axum::response::Redirect::to("/sign-in").into_response());
    }
    Ok(render(auth, Page::Reset(true, true), StatusCode::BAD_REQUEST).await)
}
#[cfg(test)]
#[tokio::test]
async fn consent_document_lists_records_and_offers_both_forms() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    let record = backbone_core::actions::consent::ConsentRecord {
        id: "00000000-0000-0000-0000-000000000009".to_owned(),
        purpose: "payroll_provider".to_owned(),
        source: "web_self_service".to_owned(),
        notice_version: "2026-01-v1".to_owned(),
        given_at: "2026-01-14 09:30:00+00".to_owned(),
        withdrawn_at: None,
    };
    let response = render_document(Arc::new(kit), Page::Consent(vec![record], None)).await;
    let body = axum::body::to_bytes(response.into_body(), 100000)
        .await
        .unwrap();
    let body = std::str::from_utf8(&body).unwrap();
    for needle in [
        "Payroll provider",
        "2026-01-v1",
        "2026-01-14",
        "Given in the app by you",
        "/gdpr/consent/withdraw",
        "name=\"notice_version\"",
    ] {
        assert!(body.contains(needle), "consent screen is missing {needle}");
    }
}

#[cfg(test)]
#[tokio::test]
async fn login_document_renders() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    let response = render_document(Arc::new(kit), Page::Login(None)).await;
    let body = axum::body::to_bytes(response.into_body(), 100000)
        .await
        .unwrap();
    assert!(std::str::from_utf8(&body).unwrap().contains("/sign-in"));
}

#[cfg(test)]
async fn body_of(page: Page) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    let response = render_document(Arc::new(kit), page).await;
    let body = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

/// Every page, in every state the handlers can put it in, with every label key they use.
/// A key missing from the dictionary panics in `document` (debug builds), failing here.
#[cfg(test)]
#[tokio::test]
async fn every_screen_renders_with_every_label_present() {
    let regional = Regional {
        locale: "en-GB".to_owned(),
        timezone: "Europe/Paris".to_owned(),
        currency: "EUR".to_owned(),
        week_start: 7,
    };
    let record = |withdrawn: Option<&str>| backbone_core::actions::consent::ConsentRecord {
        id: "00000000-0000-0000-0000-000000000009".to_owned(),
        purpose: "payroll_provider".to_owned(),
        source: "web_self_service".to_owned(),
        notice_version: "unrecorded".to_owned(),
        given_at: "2026-01-14 09:30:00+00".to_owned(),
        withdrawn_at: withdrawn.map(str::to_owned),
    };
    let mut pages = vec![Page::Login(None)];
    for key in ["session-expired", "sign-in-failed", "sign-in-limited"] {
        pages.push(Page::Login(Some(key)));
    }
    for (confirm, failed) in [(false, false), (true, false), (true, true)] {
        pages.push(Page::Reset(confirm, failed));
    }
    pages.push(Page::Region(regional.clone(), false));
    pages.push(Page::Region(regional, true));
    pages.push(Page::Consent(Vec::new(), None));
    pages.push(Page::Consent(
        vec![record(None), record(Some("2026-02-01 10:00:00+00"))],
        None,
    ));
    for key in ["consent-given-ok", "consent-withdrawn-ok"] {
        pages.push(Page::Consent(Vec::new(), Some(key)));
    }
    for key in [
        "access-denied",
        "settings-invalid",
        "settings-retry",
        "consent-invalid",
        "consent-conflict",
        "consent-not-found",
        "consent-retry",
        "session-expired",
        "export-limited",
        "export-too-large",
    ] {
        pages.push(Page::Error(key));
    }
    for page in pages {
        let body = body_of(page).await;
        assert!(body.contains("<html"), "page did not render");
    }
}

/// Regional settings must show in the form, not only persist: a non-default company
/// sees its own zone, currency and week start selected.
#[cfg(test)]
#[tokio::test]
async fn the_regional_form_shows_non_default_settings() {
    let body = body_of(Page::Region(
        Regional {
            locale: "en-GB".to_owned(),
            timezone: "Europe/Paris".to_owned(),
            currency: "EUR".to_owned(),
            week_start: 7,
        },
        false,
    ))
    .await;
    for selected in [
        r#"value="Europe/Paris" selected"#,
        r#"value="EUR" selected"#,
        r#"value="7" selected"#,
    ] {
        assert!(body.contains(selected), "form does not show {selected}");
    }
    assert!(!body.contains(r#"value="GBP" selected"#));
}
