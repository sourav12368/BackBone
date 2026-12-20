use super::{shell, *};
use axum::{body::Body, extract::multipart::MultipartRejection, http::Request};
use backbone_core::{
    actions::{
        brand::{BrandUpdate, LogoUpdate},
        erase::EraseInput,
        people::{self, InviteInput, PersonRow},
        settings::{self, Regional},
    },
    brand::{BrandOverride, Kit},
};
use leptos::prelude::*;
use uuid::Uuid;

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
struct BrandForm {
    display_name: String,
    accent_colour: String,
    has_logo: bool,
}

#[derive(Clone, Default)]
struct InviteForm {
    name: String,
    email: String,
}

#[derive(Clone)]
enum Page {
    Login(Option<&'static str>),
    Reset(bool, bool),
    Region(Regional, bool),
    Brand(BrandForm, Option<(&'static str, bool)>),
    People {
        actor: Uuid,
        rows: Vec<PersonRow>,
        invite: InviteForm,
        notice: Option<(&'static str, bool)>,
    },
    Consent(
        Vec<backbone_core::actions::consent::ConsentRecord>,
        Option<&'static str>,
    ),
    Error(&'static str),
    /// A signed-in screen: the plugins this person may open, and the screen itself.
    Signed(Vec<&'static str>, Box<Page>),
    /// Landing page of an enabled plugin, until the plugin has screens of its own.
    Plugin(&'static str),
    /// The whole menu as a page, for small screens.
    Menu,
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

fn document(kit: &Kit, overrides: &BrandOverride, page: Page) -> impl IntoView + use<> {
    // A missing label renders blank in production, so it fails loudly in debug and test
    // builds, where `every_screen_renders_with_every_label_present` renders each page.
    let t = |key: &str| {
        kit.text(key).unwrap_or_else(|_| {
            debug_assert!(false, "missing label: {key}");
            String::new()
        })
    };
    let (enabled, page) = match page {
        Page::Signed(enabled, inner) => (Some(enabled), *inner),
        other => (None, other),
    };
    let plugin_title = |id: &str| {
        backbone_core::plugin::registry()
            .ok()
            .and_then(|all| all.get(id))
            .map(|plugin| t(&plugin.menu.section))
            .unwrap_or_default()
    };
    let title = match &page {
        Page::Login(_) => t("sign-in"),
        Page::Plugin(id) => plugin_title(id),
        Page::Menu => t("nav-menu"),
        Page::Signed(..) => String::new(),
        Page::Reset(..) => t("reset-title"),
        Page::Region(..) => t("regional"),
        Page::Brand(..) => t("admin-brand"),
        Page::People { .. } => t("admin-people"),
        Page::Consent(..) => t("consent-title"),
        Page::Error(_) => t("unavailable"),
    };
    let active = match &page {
        Page::Region(..) => "/settings/region".to_owned(),
        Page::Brand(..) => "/admin/brand".to_owned(),
        Page::People { .. } => "/admin/people".to_owned(),
        Page::Consent(..) => "/gdpr/consent".to_owned(),
        Page::Plugin(id) => format!("/app/{id}"),
        Page::Menu => "/menu".to_owned(),
        _ => String::new(),
    };
    let brand = kit.effective_name(Some(overrides)).to_owned();
    let has_logo = kit.effective_logo(Some(overrides)).is_some();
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
                {saved.then(||shell::toast(t("saved"),false))}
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
        Page::Brand(form, notice) => view! {
            <p class="text-base-content/80">{t("brand-info")}</p>
            {notice.map(|(key, is_error)| shell::toast(t(key), is_error))}
            <form action="/admin/brand" method="post" enctype="multipart/form-data" class="grid min-w-0 gap-5">
                <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("brand-name")}
                    <input class="input w-full min-w-0" name="display_name" type="text" value=form.display_name required/>
                    <span class="font-normal text-base-content/80">{t("brand-name-hint")}</span>
                </label>
                <label class="grid min-w-0 gap-2 text-sm font-semibold">
                    <span class="flex items-center gap-2">
                        <span class="inline-block size-5 shrink-0 rounded border border-base-300 bg-primary" aria-hidden="true"></span>
                        <span>{t("brand-accent")}</span>
                    </span>
                    <input class="input w-full min-w-0 font-mono" name="accent_colour" type="text" value=form.accent_colour maxlength="7" pattern="#[0-9a-fA-F]{6}" required/>
                    <span class="font-normal text-base-content/80">{t("brand-accent-hint")}</span>
                </label>
                <div class="grid min-w-0 gap-3">
                    <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("brand-logo")}
                        <input class="file-input w-full max-w-full min-w-0 overflow-hidden" name="logo" type="file" accept="image/png,.png"/>
                        <span class="font-normal text-base-content/80">{t("brand-logo-hint")}</span>
                    </label>
                    {if form.has_logo {
                        view! {
                            <div class="grid min-w-0 gap-3 rounded-box border border-base-300 bg-base-100 p-3">
                                <img class="max-h-12 max-w-full self-start" src="/assets/logo.png" alt=brand.clone()/>
                                <label class="flex items-start gap-3 text-sm font-normal cursor-pointer">
                                    <input class="checkbox checkbox-sm mt-0.5 shrink-0" type="checkbox" name="remove_logo" value="1"/>
                                    <span class="min-w-0 wrap-anywhere">{t("brand-logo-remove")}</span>
                                </label>
                            </div>
                        }.into_any()
                    } else {
                        view! {
                            <p class="text-sm text-base-content/80">{t("brand-logo-empty")}</p>
                        }.into_any()
                    }}
                </div>
                <button class="btn btn-primary w-full" type="submit">{t("save")}</button>
            </form>
        }.into_any(),
        Page::People { actor, rows, invite, notice } => {
            let directory = if rows.is_empty() {
                shell::empty_state(t("people-empty-title"), t("people-empty-text")).into_any()
            } else {
                let cards = rows.iter().map(|person| {
                    let status_key = match person.status.as_str() {
                        "active" => "people-status-active",
                        "invited" => "people-status-invited",
                        _ => "people-status-inactive",
                    };
                    let is_self = person.id == actor;
                    let roles_text = if person.roles.is_empty() {
                        t("people-roles-none")
                    } else {
                        person.roles.join(", ")
                    };
                    let deactivate_action = format!("/admin/people/{}/deactivate", person.id);
                    let erase_action = format!("/admin/people/{}/erase", person.id);
                    view! {
                        <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                            <div class="grid min-w-0 gap-1">
                                <div class="flex flex-wrap items-center gap-2">
                                    <h3 class="text-lg font-semibold wrap-anywhere">{person.name.clone()}</h3>
                                    <span class="badge badge-outline">{t(status_key)}</span>
                                    {person.is_owner.then(|| view!{<span class="badge badge-outline">{t("people-badge-owner")}</span>})}
                                    {person.held.then(|| view!{<span class="badge badge-outline">{t("people-badge-hold")}</span>})}
                                    {is_self.then(|| view!{<span class="badge badge-outline">{t("people-badge-you")}</span>})}
                                </div>
                                <p class="text-sm text-base-content/80 wrap-anywhere">{person.email.clone()}</p>
                                <p class="text-sm text-base-content/80 wrap-anywhere">
                                    <span class="font-semibold">{t("people-roles-label")}{": "}</span>
                                    {roles_text}
                                </p>
                            </div>
                            {(!is_self).then(|| view! {
                                <div class="grid min-w-0 gap-2">
                                    {(person.status != "inactive").then(|| view! {
                                        <details class="min-w-0">
                                            <summary class="btn btn-outline btn-sm">{t("people-deactivate")}</summary>
                                            <form action=deactivate_action method="post" class="mt-3 rounded-box border border-base-300 bg-base-200 p-3 grid min-w-0 gap-3">
                                                <p class="text-sm text-base-content/80">{t("people-deactivate-info")}</p>
                                                {person.is_owner.then(|| view!{<p class="text-sm font-semibold">{t("people-deactivate-owner-note")}</p>})}
                                                <label class="flex items-start gap-2 text-sm cursor-pointer">
                                                    <input class="checkbox checkbox-sm mt-0.5 shrink-0" type="checkbox" name="confirm" value="1" required/>
                                                    <span class="min-w-0 wrap-anywhere">{t("people-deactivate-confirm")}</span>
                                                </label>
                                                <button class="btn btn-warning btn-sm w-full sm:w-auto" type="submit">{t("people-deactivate-submit")}</button>
                                            </form>
                                        </details>
                                    })}
                                    {if person.is_owner {
                                        view! {
                                            <p class="text-xs text-base-content/80">{t("people-owner-protected")}</p>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <details class="min-w-0">
                                                <summary class="btn btn-outline btn-error btn-sm">{t("people-erase")}</summary>
                                                <form action=erase_action method="post" class="mt-3 rounded-box border border-base-300 bg-base-200 p-3 grid min-w-0 gap-3">
                                                    <p class="text-sm text-base-content/80">{t("people-erase-info")}</p>
                                                    {person.held.then(|| view!{<p class="text-sm font-semibold">{t("people-erase-held-note")}</p>})}
                                                    <label class="grid min-w-0 gap-1 text-sm font-semibold">{t("people-erase-confirm-email")}
                                                        <input class="input input-sm w-full min-w-0" name="confirm_email" type="email" maxlength="254" autocomplete="off" required/>
                                                    </label>
                                                    <label class="grid min-w-0 gap-1 text-sm font-semibold">{t("people-erase-reason-label")}
                                                        <input class="input input-sm w-full min-w-0" name="reason" type="text" minlength="3" maxlength="500" required/>
                                                    </label>
                                                    <label class="grid min-w-0 gap-1 text-sm font-semibold">{t("authenticator-code")}
                                                        <input class="input input-sm w-full min-w-0 tracking-widest" name="code" inputmode="numeric" autocomplete="one-time-code" minlength="6" maxlength="6" pattern="[0-9]{6}" required/>
                                                        <span class="font-normal text-base-content/80">{t("code-hint")}</span>
                                                    </label>
                                                    <button class="btn btn-error btn-sm w-full sm:w-auto" type="submit">{t("people-erase-submit")}</button>
                                                </form>
                                            </details>
                                        }.into_any()
                                    }}
                                </div>
                            })}
                        </li>
                    }
                }).collect_view();
                view! { <ul class="grid min-w-0 gap-4">{cards}</ul> }.into_any()
            };
            view! {
                <p class="text-base-content/80">{t("people-info")}</p>
                {notice.map(|(key, is_error)| shell::toast(t(key), is_error))}
                <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("people-invite-title")}</h2>
                    <form action="/admin/people/invite" method="post" class="grid min-w-0 gap-4">
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("people-name")}
                            <input class="input w-full min-w-0" name="name" type="text" maxlength="120" value=invite.name required/>
                            <span class="font-normal text-base-content/80">{t("people-name-hint")}</span>
                        </label>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("email")}
                            <input class="input w-full min-w-0" name="email" type="email" maxlength="254" value=invite.email required/>
                        </label>
                        <button class="btn btn-primary w-full sm:w-auto" type="submit">{t("people-invite-submit")}</button>
                    </form>
                </section>
                <section class="grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("people-list-title")}</h2>
                    {directory}
                </section>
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
                {message.map(|key|shell::toast(t(key),false))}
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
        Page::Signed(..)=>().into_any(),
        Page::Plugin(_)=>shell::empty_state(t("plugin-empty-title"),t("plugin-empty-text")).into_any(),
        Page::Menu=>{
            let menu=shell::menu(kit,enabled.as_deref().unwrap_or_default());
            shell::menu_list(&menu,&active,kit).into_any()
        },
        Page::Error(key)=>view!{
            <p role="alert">{t(key)}</p>
            <a class="link link-primary" href="/sign-in">{t("sign-in")}</a>
        }.into_any()
    };
    let menu = enabled.as_deref().map(|ids| shell::menu(kit, ids));
    let body = match menu {
        Some(menu) => shell::frame(kit, &brand, has_logo, &menu, &active, title.clone(), content).into_any(),
        None => view! {
            <main class="min-h-screen grid place-items-center p-4 sm:p-8">
                <div class="card w-full max-w-4xl overflow-hidden shadow-xl bg-base-100 md:grid md:grid-cols-5">
                    <div class="relative flex flex-col justify-between gap-6 bg-neutral text-neutral-content p-6 md:p-10 md:col-span-2">
                        <div class="flex items-center justify-between gap-4">
                            {if has_logo {
                                view!{<img class="max-h-12 max-w-full" src="/assets/logo.png" alt=brand.clone()/>}.into_any()
                            }else{
                                view!{<span class="text-xl font-bold tracking-tight wrap-anywhere">{brand.clone()}</span>}.into_any()
                            }}
                        </div>
                        <svg aria-hidden="true" viewBox="0 0 240 230" class="hidden md:block w-full" fill="none" stroke="currentColor" stroke-width="1.4">
                            {(0..13).map(|n|view!{
                                <rect x="56" y="30" width="128" height="170" rx="32" transform=format!("rotate({} 120 115)",n*7) opacity=format!("{}",0.25+n as f32*0.055)/>
                            }).collect_view()}
                        </svg>
                        <span class="hidden md:block text-sm">{t("vendor-credit")}</span>
                    </div>
                    <section class="card-body gap-6 p-6 sm:p-10 md:col-span-3">
                        <h1 class="text-3xl font-semibold tracking-tight">{title.clone()}</h1>
                        {content}
                    </section>
                </div>
            </main>
        }
        .into_any(),
    };
    view! {
        <!DOCTYPE html>
        <html lang="en-GB">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width,initial-scale=1"/>
                <title>{title}" · "{brand}</title>
                <link rel="stylesheet" href="/assets/app.css"/>
                <link rel="stylesheet" href="/assets/theme.css"/>
            </head>
            <body class="min-h-screen bg-base-200 text-base-content">{body}</body>
        </html>
    }
}

async fn render_document(kit: Arc<Kit>, overrides: BrandOverride, page: Page) -> Response {
    // Direct handlers bypass the executor setup in Leptos route registration.
    let _ = any_spawner::Executor::init_tokio();
    leptos_axum::render_app_async(move || document(&kit, &overrides, page.clone()))(Request::new(
        Body::empty(),
    ))
    .await
}

async fn render_with_session(
    auth: Arc<Auth>,
    session_hash: Option<&[u8; 32]>,
    page: Page,
    status: StatusCode,
) -> Response {
    let is_error_page = matches!(&page, Page::Error(_));
    let (page, status, overrides) = match actions::brand::effective(&auth.pool, session_hash).await
    {
        Ok(overrides) => (page, status, overrides),
        Err(_) if is_error_page => (page, status, BrandOverride::default()),
        Err(_) => (
            Page::Error("settings-retry"),
            StatusCode::SERVICE_UNAVAILABLE,
            BrandOverride::default(),
        ),
    };
    let mut response = render_document(auth.kit.clone(), overrides, page).await;
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'none'; style-src 'self'; img-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"));
    response
}

async fn render(auth: Arc<Auth>, page: Page, status: StatusCode) -> Response {
    render_with_session(auth, None, page, status).await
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

/// Read the menu, which is also the active-session check for screens that have no action
/// of their own: an ended session gets the sign-in page and a storage fault gets a retry
/// page, never a signed-in frame.
async fn session_menu(auth: &Arc<Auth>, hash: &[u8; 32]) -> Result<Vec<&'static str>, Response> {
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: hash,
    };
    match plugins::menu(&ctx).await {
        Ok(enabled) => Ok(enabled),
        Err(ActionError::Storage) => Err(render(
            auth.clone(),
            Page::Error("settings-retry"),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await),
        Err(_) => Err(render(
            auth.clone(),
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await),
    }
}

/// Render a screen inside the signed-in frame, after checking the session.
async fn signed_render(
    auth: Arc<Auth>,
    hash: &[u8; 32],
    page: Page,
    status: StatusCode,
) -> Response {
    match session_menu(&auth, hash).await {
        Ok(enabled) => {
            render_with_session(
                auth,
                Some(hash),
                Page::Signed(enabled, Box::new(page)),
                status,
            )
            .await
        }
        Err(refusal) => refusal,
    }
}

/// The whole menu as a page, reached from the bottom bar on small screens.
pub(super) async fn menu(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    signed_render(auth, &hash, Page::Menu, StatusCode::OK).await
}

/// Landing page for an enabled plugin. Disabled, unknown or forbidden plugins get a plain
/// refusal, decided by the same server check as `/api/plugins/{id}`.
pub(super) async fn plugin_home(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    // Check the session first, so an ended one never learns which plugins exist.
    let enabled = match session_menu(&auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return refusal,
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let known = backbone_core::plugin::registry()
        .ok()
        .and_then(|all| all.get_key_value(&id))
        .map(|(key, _)| key.as_str());
    let result = match known {
        Some(key) => plugins::route(&ctx, key).await.map(|()| key),
        None => Err(ActionError::PluginDisabled),
    };
    match result {
        Ok(key) => {
            let page = Page::Signed(enabled, Box::new(Page::Plugin(key)));
            render_with_session(auth, Some(&hash), page, StatusCode::OK).await
        }
        Err(error) => {
            let status = plugin_failure(error);
            let key = if status == StatusCode::NOT_FOUND {
                "page-missing"
            } else if status == StatusCode::SERVICE_UNAVAILABLE {
                "settings-retry"
            } else {
                "access-denied"
            };
            render(auth, Page::Error(key), status).await
        }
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
        Ok(data) => signed_render(auth, &hash, Page::Region(data, saved), StatusCode::OK).await,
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

fn brand_form_from(kit: &Kit, overrides: &BrandOverride) -> BrandForm {
    BrandForm {
        display_name: kit.effective_name(Some(overrides)).to_owned(),
        accent_colour: overrides
            .accent_colour
            .clone()
            .unwrap_or_else(|| kit.primary_colour().to_owned()),
        has_logo: kit.effective_logo(Some(overrides)).is_some(),
    }
}

pub(super) async fn brand(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let enabled = match session_menu(&auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return refusal,
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::brand::read(&ctx).await {
        Ok(overrides) => {
            let form = brand_form_from(&auth.kit, &overrides);
            render_with_session(
                auth,
                Some(&hash),
                Page::Signed(enabled, Box::new(Page::Brand(form, None))),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("brand-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

enum ParsedBrandForm {
    Ready(BrandUpdate),
    Invalid {
        display_name: Option<String>,
        accent_colour: Option<String>,
        error_key: &'static str,
    },
}

async fn parse_brand_multipart(mut multipart: Multipart) -> ParsedBrandForm {
    const MAX_TEXT: usize = 4096;
    const MAX_LOGO: usize = 512 * 1024;
    let mut display_name: Option<String> = None;
    let mut accent_colour: Option<String> = None;
    let mut remove_logo = false;
    let mut logo_bytes: Option<Vec<u8>> = None;
    let mut logo_too_large = false;
    let mut bad_field = false;

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => {
                bad_field = true;
                break;
            }
        };
        let Some(name) = field.name().map(str::to_owned) else {
            bad_field = true;
            break;
        };
        match name.as_str() {
            "display_name" => match read_text_field(field, MAX_TEXT).await {
                Ok(text) => display_name = Some(text),
                Err(_) => {
                    bad_field = true;
                    break;
                }
            },
            "accent_colour" => match read_text_field(field, MAX_TEXT).await {
                Ok(text) => accent_colour = Some(text),
                Err(_) => {
                    bad_field = true;
                    break;
                }
            },
            "remove_logo" => match read_text_field(field, 64).await {
                Ok(text) => remove_logo = matches!(text.trim(), "1" | "true" | "on"),
                Err(_) => {
                    bad_field = true;
                    break;
                }
            },
            "logo" => {
                let has_filename = field.file_name().is_some_and(|n| !n.is_empty());
                match read_logo_field(field, MAX_LOGO).await {
                    Ok(bytes) => {
                        if !bytes.is_empty() || has_filename {
                            logo_bytes = Some(bytes);
                        }
                    }
                    Err(true) => {
                        logo_too_large = true;
                    }
                    Err(false) => {
                        bad_field = true;
                        break;
                    }
                }
            }
            _ => {
                bad_field = true;
                break;
            }
        }
    }

    if bad_field {
        return ParsedBrandForm::Invalid {
            display_name,
            accent_colour,
            error_key: "brand-invalid",
        };
    }
    if logo_too_large || (remove_logo && logo_bytes.is_some()) {
        return ParsedBrandForm::Invalid {
            display_name,
            accent_colour,
            error_key: "brand-logo-invalid",
        };
    }
    let (Some(display_name), Some(accent_colour)) = (display_name, accent_colour) else {
        return ParsedBrandForm::Invalid {
            display_name: None,
            accent_colour: None,
            error_key: "brand-invalid",
        };
    };
    let logo = if remove_logo {
        LogoUpdate::Remove
    } else if let Some(bytes) = logo_bytes {
        LogoUpdate::Replace(bytes)
    } else {
        LogoUpdate::Keep
    };
    ParsedBrandForm::Ready(BrandUpdate {
        display_name,
        accent_colour,
        logo,
    })
}

async fn read_text_field(
    mut field: axum::extract::multipart::Field<'_>,
    max: usize,
) -> Result<String, ()> {
    let mut buf = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| ())? {
        if buf.len().saturating_add(chunk.len()) > max {
            return Err(());
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|_| ())
}

async fn read_logo_field(
    mut field: axum::extract::multipart::Field<'_>,
    max: usize,
) -> Result<Vec<u8>, bool> {
    let mut buf = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| false)? {
        if buf.len().saturating_add(chunk.len()) > max {
            return Err(true);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

pub(super) async fn save_brand(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let enabled = match session_menu(&auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return refusal,
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let current = match actions::brand::read(&ctx).await {
        Ok(overrides) => overrides,
        Err(ActionError::Denied) => {
            return render_with_session(
                auth,
                Some(&hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        Err(_) => {
            return render_with_session(
                auth,
                Some(&hash),
                Page::Error("brand-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }
    };
    let Ok(multipart) = multipart else {
        let form = brand_form_from(&auth.kit, &current);
        return render_with_session(
            auth,
            Some(&hash),
            Page::Signed(
                enabled,
                Box::new(Page::Brand(form, Some(("brand-invalid", true)))),
            ),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let current_form = brand_form_from(&auth.kit, &current);
    let (input, submitted_name, submitted_colour) = match parse_brand_multipart(multipart).await {
        ParsedBrandForm::Ready(input) => {
            let name = input.display_name.clone();
            let colour = input.accent_colour.clone();
            (input, name, colour)
        }
        ParsedBrandForm::Invalid {
            display_name,
            accent_colour,
            error_key,
        } => {
            let form = BrandForm {
                display_name: display_name.unwrap_or(current_form.display_name),
                accent_colour: accent_colour.unwrap_or(current_form.accent_colour),
                has_logo: current_form.has_logo,
            };
            return render_with_session(
                auth,
                Some(&hash),
                Page::Signed(
                    enabled,
                    Box::new(Page::Brand(form, Some((error_key, true)))),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
    };

    if let Err(error_key) = input.validate_with_kit(&auth.kit) {
        let form = BrandForm {
            display_name: submitted_name,
            accent_colour: submitted_colour,
            has_logo: current_form.has_logo,
        };
        return render_with_session(
            auth,
            Some(&hash),
            Page::Signed(
                enabled,
                Box::new(Page::Brand(form, Some((error_key, true)))),
            ),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }

    match actions::run::<actions::brand::Update>(&ctx, input).await {
        Ok(()) => match actions::brand::read(&ctx).await {
            Ok(updated) => {
                let form = brand_form_from(&auth.kit, &updated);
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Signed(
                        enabled,
                        Box::new(Page::Brand(form, Some(("brand-saved", false)))),
                    ),
                    StatusCode::OK,
                )
                .await
            }
            Err(_) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("brand-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await
            }
        },
        Err(ActionError::Invalid) => {
            let form = BrandForm {
                display_name: submitted_name,
                accent_colour: submitted_colour,
                has_logo: current_form.has_logo,
            };
            render_with_session(
                auth,
                Some(&hash),
                Page::Signed(
                    enabled,
                    Box::new(Page::Brand(form, Some(("brand-invalid", true)))),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("brand-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn region(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    settings_response(auth, headers, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeactivateForm {
    confirm: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EraseForm {
    confirm_email: String,
    reason: String,
    code: String,
}

async fn people_context(
    auth: &Arc<Auth>,
    headers: &HeaderMap,
) -> Result<([u8; 32], Vec<&'static str>, Uuid, Vec<PersonRow>), Response> {
    let Ok(hash) = session_hash(headers) else {
        return Err(render(
            auth.clone(),
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await);
    };
    let enabled = match session_menu(auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return Err(refusal),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match people::list_for_admin(&ctx).await {
        Ok((actor, rows)) => Ok((hash, enabled, actor, rows)),
        Err(ActionError::Denied) => Err(render_with_session(
            auth.clone(),
            Some(&hash),
            Page::Error("access-denied"),
            StatusCode::FORBIDDEN,
        )
        .await),
        Err(_) => Err(render_with_session(
            auth.clone(),
            Some(&hash),
            Page::Error("people-retry"),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await),
    }
}

async fn render_people(
    auth: Arc<Auth>,
    hash: &[u8; 32],
    enabled: Vec<&'static str>,
    actor: Uuid,
    rows: Vec<PersonRow>,
    invite: InviteForm,
    notice: Option<(&'static str, bool)>,
    status: StatusCode,
) -> Response {
    render_with_session(
        auth,
        Some(hash),
        Page::Signed(
            enabled,
            Box::new(Page::People {
                actor,
                rows,
                invite,
                notice,
            }),
        ),
        status,
    )
    .await
}

pub(super) async fn people(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let (hash, enabled, actor, rows) = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    render_people(
        auth,
        &hash,
        enabled,
        actor,
        rows,
        InviteForm::default(),
        None,
        StatusCode::OK,
    )
    .await
}

pub(super) async fn invite_person(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<InviteInput>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let (hash, enabled, actor, rows) = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(input)) = form else {
        return render_people(
            auth,
            &hash,
            enabled,
            actor,
            rows,
            InviteForm::default(),
            Some(("people-invite-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let preserved = InviteForm {
        name: input.name.clone(),
        email: input.email.clone(),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::run::<people::Invite>(&ctx, input).await {
        Ok(_) => match people::list_for_admin(&ctx).await {
            Ok((actor, rows)) => {
                render_people(
                    auth,
                    &hash,
                    enabled,
                    actor,
                    rows,
                    InviteForm::default(),
                    Some(("people-invited-ok", false)),
                    StatusCode::OK,
                )
                .await
            }
            Err(_) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("people-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await
            }
        },
        Err(ActionError::Invalid) => {
            render_people(
                auth,
                &hash,
                enabled,
                actor,
                rows,
                preserved,
                Some(("people-invite-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Conflict) => {
            render_people(
                auth,
                &hash,
                enabled,
                actor,
                rows,
                preserved,
                Some(("people-invite-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("people-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn deactivate_person(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Result<Form<DeactivateForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let (hash, enabled, actor, rows) = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(target) = id.parse::<Uuid>() else {
        return render_people(
            auth,
            &hash,
            enabled,
            actor,
            rows,
            InviteForm::default(),
            Some(("people-deactivate-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(Form(form)) = form else {
        return render_people(
            auth,
            &hash,
            enabled,
            actor,
            rows,
            InviteForm::default(),
            Some(("people-confirm-required", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let confirmed = form
        .confirm
        .as_deref()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "on"));
    if !confirmed {
        return render_people(
            auth,
            &hash,
            enabled,
            actor,
            rows,
            InviteForm::default(),
            Some(("people-confirm-required", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::run::<actions::Deactivate>(&ctx, target).await {
        Ok(()) => match people::list_for_admin(&ctx).await {
            Ok((actor, rows)) => {
                render_people(
                    auth,
                    &hash,
                    enabled,
                    actor,
                    rows,
                    InviteForm::default(),
                    Some(("people-deactivated-ok", false)),
                    StatusCode::OK,
                )
                .await
            }
            Err(_) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("people-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await
            }
        },
        Err(ActionError::Invalid) => {
            render_people(
                auth,
                &hash,
                enabled,
                actor,
                rows,
                InviteForm::default(),
                Some(("people-deactivate-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Denied) => match people::list_for_admin(&ctx).await {
            Ok((actor, rows)) => {
                render_people(
                    auth,
                    &hash,
                    enabled,
                    actor,
                    rows,
                    InviteForm::default(),
                    Some(("people-deactivate-denied", true)),
                    StatusCode::FORBIDDEN,
                )
                .await
            }
            Err(ActionError::Denied) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("access-denied"),
                    StatusCode::FORBIDDEN,
                )
                .await
            }
            Err(_) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("people-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await
            }
        },
        Err(_) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("people-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn erase_person(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Result<Form<EraseForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let (hash, enabled, actor, rows) = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(target) = id.parse::<Uuid>() else {
        return render_people(
            auth,
            &hash,
            enabled,
            actor,
            rows,
            InviteForm::default(),
            Some(("people-erase-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let allowed = auth
        .erasures
        .lock()
        .map_err(|_| ())
        .map(|mut attempts| attempts.allow(Instant::now(), peer.ip(), &hex::encode(hash)));
    match allowed {
        Ok(true) => {}
        Ok(false) => {
            return render_people(
                auth,
                &hash,
                enabled,
                actor,
                rows,
                InviteForm::default(),
                Some(("people-erase-limited", true)),
                StatusCode::TOO_MANY_REQUESTS,
            )
            .await;
        }
        Err(_) => {
            return render_with_session(
                auth,
                Some(&hash),
                Page::Error("people-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }
    }
    let Ok(Form(form)) = form else {
        return render_people(
            auth,
            &hash,
            enabled,
            actor,
            rows,
            InviteForm::default(),
            Some(("people-erase-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::erase::erase(
        &ctx,
        &auth.key,
        EraseInput::new(target, form.confirm_email, form.reason),
        form.code.trim(),
    )
    .await
    {
        Ok(()) => match people::list_for_admin(&ctx).await {
            Ok((actor, rows)) => {
                render_people(
                    auth,
                    &hash,
                    enabled,
                    actor,
                    rows,
                    InviteForm::default(),
                    Some(("people-erased-ok", false)),
                    StatusCode::OK,
                )
                .await
            }
            Err(_) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("people-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await
            }
        },
        Err(error) => {
            let (key, status) = match error {
                ActionError::Invalid => ("people-erase-invalid", StatusCode::BAD_REQUEST),
                ActionError::Confirmation => ("people-erase-confirmation", StatusCode::BAD_REQUEST),
                ActionError::Reason => ("people-erase-reason", StatusCode::BAD_REQUEST),
                ActionError::StepUp => ("people-erase-step-up", StatusCode::BAD_REQUEST),
                ActionError::Held => ("people-erase-held", StatusCode::CONFLICT),
                ActionError::Retention(_) => ("people-erase-retention", StatusCode::CONFLICT),
                ActionError::Denied => {
                    return match people::list_for_admin(&ctx).await {
                        Ok((actor, rows)) => {
                            render_people(
                                auth,
                                &hash,
                                enabled,
                                actor,
                                rows,
                                InviteForm::default(),
                                Some(("people-erase-denied", true)),
                                StatusCode::FORBIDDEN,
                            )
                            .await
                        }
                        Err(ActionError::Denied) => {
                            render_with_session(
                                auth,
                                Some(&hash),
                                Page::Error("access-denied"),
                                StatusCode::FORBIDDEN,
                            )
                            .await
                        }
                        Err(_) => {
                            render_with_session(
                                auth,
                                Some(&hash),
                                Page::Error("people-retry"),
                                StatusCode::SERVICE_UNAVAILABLE,
                            )
                            .await
                        }
                    };
                }
                _ => {
                    return render_with_session(
                        auth,
                        Some(&hash),
                        Page::Error("people-retry"),
                        StatusCode::SERVICE_UNAVAILABLE,
                    )
                    .await;
                }
            };
            render_people(
                auth,
                &hash,
                enabled,
                actor,
                rows,
                InviteForm::default(),
                Some((key, true)),
                status,
            )
            .await
        }
    }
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
        Ok(records) => signed_render(auth, &hash, Page::Consent(records, message), status).await,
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
    let response = render_document(
        Arc::new(kit),
        BrandOverride::default(),
        Page::Consent(vec![record], None),
    )
    .await;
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
    let response =
        render_document(Arc::new(kit), BrandOverride::default(), Page::Login(None)).await;
    let body = axum::body::to_bytes(response.into_body(), 100000)
        .await
        .unwrap();
    assert!(std::str::from_utf8(&body).unwrap().contains("/sign-in"));
}

#[cfg(test)]
async fn body_of_with_override(page: Page, overrides: BrandOverride) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    let response = render_document(Arc::new(kit), overrides, page).await;
    let body = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

#[cfg(test)]
async fn body_of(page: Page) -> String {
    body_of_with_override(page, BrandOverride::default()).await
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
    let brand_form = BrandForm {
        display_name: "Acme Ltd".to_owned(),
        accent_colour: "#005b50".to_owned(),
        has_logo: true,
    };
    pages.push(Page::Brand(brand_form.clone(), None));
    pages.push(Page::Brand(brand_form, Some(("brand-saved", false))));
    for key in [
        "brand-invalid",
        "brand-name-invalid",
        "brand-colour-invalid",
        "brand-colour-contrast",
        "brand-logo-invalid",
    ] {
        pages.push(Page::Brand(
            BrandForm {
                display_name: "Acme Ltd".to_owned(),
                accent_colour: "#ff0000".to_owned(),
                has_logo: false,
            },
            Some((key, true)),
        ));
    }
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
        "brand-retry",
        "people-retry",
    ] {
        pages.push(Page::Error(key));
    }
    let sample_people = vec![
        PersonRow {
            id: Uuid::from_u128(1),
            name: "Owner Person".to_owned(),
            email: "owner@example.invalid".to_owned(),
            status: "active".to_owned(),
            roles: vec!["Owner".to_owned()],
            is_owner: true,
            held: false,
        },
        PersonRow {
            id: Uuid::from_u128(2),
            name: "Invited Person".to_owned(),
            email: "invited@example.invalid".to_owned(),
            status: "invited".to_owned(),
            roles: vec![],
            is_owner: false,
            held: true,
        },
        PersonRow {
            id: Uuid::from_u128(3),
            name: "Inactive Person".to_owned(),
            email: "inactive@example.invalid".to_owned(),
            status: "inactive".to_owned(),
            roles: vec!["Staff".to_owned()],
            is_owner: false,
            held: false,
        },
    ];
    let enabled = vec!["leads", "people"];
    for inner in [
        Page::Region(
            Regional {
                locale: "en-GB".to_owned(),
                timezone: "Europe/Paris".to_owned(),
                currency: "EUR".to_owned(),
                week_start: 1,
            },
            true,
        ),
        Page::Brand(
            BrandForm {
                display_name: "Workspace".to_owned(),
                accent_colour: "#005b50".to_owned(),
                has_logo: false,
            },
            None,
        ),
        Page::People {
            actor: Uuid::from_u128(1),
            rows: vec![],
            invite: InviteForm::default(),
            notice: None,
        },
        Page::People {
            actor: Uuid::from_u128(1),
            rows: sample_people.clone(),
            invite: InviteForm {
                name: "New Person".to_owned(),
                email: "new@example.invalid".to_owned(),
            },
            notice: Some(("people-invited-ok", false)),
        },
        Page::People {
            actor: Uuid::from_u128(1),
            rows: sample_people.clone(),
            invite: InviteForm::default(),
            notice: Some(("people-deactivated-ok", false)),
        },
        Page::People {
            actor: Uuid::from_u128(1),
            rows: sample_people,
            invite: InviteForm::default(),
            notice: Some(("people-erased-ok", false)),
        },
        Page::Consent(Vec::new(), Some("consent-given-ok")),
        Page::Plugin("leads"),
        Page::Menu,
    ] {
        pages.push(Page::Signed(enabled.clone(), Box::new(inner.clone())));
        pages.push(Page::Signed(Vec::new(), Box::new(inner)));
    }
    for notice_key in [
        "people-invite-invalid",
        "people-invite-conflict",
        "people-confirm-required",
        "people-deactivate-invalid",
        "people-deactivate-denied",
        "people-erase-invalid",
        "people-erase-confirmation",
        "people-erase-reason",
        "people-erase-step-up",
        "people-erase-denied",
        "people-erase-held",
        "people-erase-retention",
        "people-erase-limited",
    ] {
        pages.push(Page::Signed(
            enabled.clone(),
            Box::new(Page::People {
                actor: Uuid::from_u128(1),
                rows: vec![],
                invite: InviteForm::default(),
                notice: Some((notice_key, true)),
            }),
        ));
    }
    for page in pages {
        let body = body_of(page).await;
        assert!(body.contains("<html"), "page did not render");
    }
}

/// The frame links only to what is switched on, marks the current page, and offers both the
/// sidebar and the small-screen bar. A plugin that is off never appears.
#[cfg(test)]
#[tokio::test]
async fn the_frame_lists_enabled_plugins_and_marks_the_current_page() {
    let body = body_of(Page::Signed(vec!["leads"], Box::new(Page::Plugin("leads")))).await;
    assert!(body.contains(r#"href="/app/leads""#));
    assert!(!body.contains(r#"href="/app/payroll""#));
    assert!(body.contains(r#"aria-current="page""#));
    assert!(body.contains(r#"href="/menu""#));
    assert!(body.contains("Nothing here yet"));
    assert!(body.contains(r##"href="#main""##));
    assert_eq!(body.matches("<h1").count(), 1);
    assert!(body.contains(r#"href="/admin/people""#));
    assert!(body.contains(r#"href="/admin/brand""#));
    for unfinished in [
        "/admin/roles",
        "/admin/groups",
        "/admin/plugins",
        "/admin/activity",
        "/admin/gdpr",
    ] {
        assert!(
            !body.contains(unfinished),
            "unfinished admin screen {unfinished} must not be linked"
        );
    }
    let plain = body_of(Page::Login(None)).await;
    assert!(!plain.contains(r#"href="/menu""#));
}

#[cfg(test)]
#[tokio::test]
async fn brand_override_renders_in_shell_and_form() {
    let body = body_of_with_override(
        Page::Signed(
            vec![],
            Box::new(Page::Brand(
                BrandForm {
                    display_name: "Northwind Co".to_owned(),
                    accent_colour: "#1d4ed8".to_owned(),
                    has_logo: true,
                },
                Some(("brand-saved", false)),
            )),
        ),
        BrandOverride {
            display_name: Some("Northwind Co".to_owned()),
            accent_colour: Some("#1d4ed8".to_owned()),
            logo_png: Some(vec![1, 2, 3]),
            logo_removed: false,
        },
    )
    .await;
    for needle in [
        "Northwind Co",
        r#"value="Northwind Co""#,
        r##"value="#1d4ed8""##,
        r#"name="logo""#,
        r#"name="remove_logo""#,
        r#"src="/assets/logo.png""#,
        r#"role="status""#,
    ] {
        assert!(body.contains(needle), "brand screen missing {needle}");
    }
    assert_eq!(body.matches("<h1").count(), 1);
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
