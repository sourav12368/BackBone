use super::{shell, *};
use axum::{body::Body, extract::multipart::MultipartRejection, http::Request};
use backbone_core::{
    actions::{
        Validate,
        activity::{self, ActivityAction, ActivityEntry, ActivityPage, ActivityQuery, ActorRef},
        brand::{BrandUpdate, LogoUpdate},
        breach, consent, dpia,
        erase::EraseInput,
        groups::{self, GroupInput, GroupPerson, GroupRow, GroupsBoard, MemberInput},
        invitation,
        people::{self, InviteInput, PersonRow},
        processing,
        retention::{self, DataType as RetentionDataType},
        role_plugins::{self, RoleChoice, RolePluginStatus, RoleSwitch},
        roles::{
            self, AssignInput, Cell as RoleCell, Level as RoleLevel, RoleCard, RoleInput,
            RoleMember, RolesBoard,
        },
        settings::{self, Regional},
        view_as::{self, PluginView, Preview as ViewAsPreview},
    },
    brand::{BrandOverride, Kit},
};
use leptos::prelude::*;
use std::collections::BTreeSet;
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
struct PluginRowView {
    id: String,
    label: String,
    company_enabled: bool,
    available: bool,
    requires: Vec<String>,
    dependents: Vec<String>,
}

#[derive(Clone)]
struct PluginDependencyWarning {
    role_id: Uuid,
    role_name: String,
    plugin_id: String,
    plugin_label: String,
    available: bool,
    targets: Vec<String>,
}

#[derive(Clone, Default, Debug)]
struct RoleEditorForm {
    id: Option<Uuid>,
    name: String,
    grid: Vec<RoleCell>,
    owner_restricted: Vec<String>,
}

impl RoleEditorForm {
    fn from_card(card: &RoleCard) -> Self {
        Self {
            id: Some(card.id),
            name: card.name.clone(),
            grid: card.grid.clone(),
            owner_restricted: card.owner_restricted.clone(),
        }
    }

    fn is_owner_restricted(&self, capability: &str) -> bool {
        self.owner_restricted.iter().any(|c| c == capability)
    }

    fn level_value(&self, capability: &str) -> &'static str {
        if self.is_owner_restricted(capability) {
            return "off";
        }
        match self
            .grid
            .iter()
            .find(|c| c.capability == capability)
            .map(|c| c.level)
        {
            None => "unset",
            Some(RoleLevel::Off) => "off",
            Some(RoleLevel::Own) => "own",
            Some(RoleLevel::Team) => "team",
            Some(RoleLevel::All) => "all",
        }
    }
}

#[derive(Clone, Default, Debug)]
struct GroupEditorForm {
    id: Option<Uuid>,
    name: String,
}

impl GroupEditorForm {
    fn from_row(row: &GroupRow) -> Self {
        Self {
            id: Some(row.id),
            name: row.name.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GdprSettingsTools {
    processing_count: usize,
    breach_count: usize,
    dpia_count: usize,
    retention_count: usize,
    retention_in_force: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GdprPeopleTools {
    erasable_count: usize,
    held_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RetentionRuleView {
    data_type: RetentionDataType,
    retention_days: i32,
    in_force: bool,
    updated_at: String,
}

impl From<retention::RetentionRule> for RetentionRuleView {
    fn from(rule: retention::RetentionRule) -> Self {
        Self {
            data_type: rule.data_type,
            retention_days: rule.retention_days,
            in_force: rule.in_force,
            updated_at: rule.updated_at,
        }
    }
}

#[derive(Clone)]
enum Page {
    Login(Option<&'static str>),
    Reset(bool, bool),
    InviteStart(bool),
    InviteComplete {
        email: String,
        challenge: String,
        secret: String,
    },
    InviteCompleteError,
    Region(Regional, bool),
    Brand(BrandForm, Option<(&'static str, bool)>),
    People {
        actor: Uuid,
        rows: Vec<PersonRow>,
        invite: InviteForm,
        notice: Option<(&'static str, bool)>,
    },
    Roles {
        roles: Vec<RoleCard>,
        people: Vec<RoleMember>,
        editor: RoleEditorForm,
        notice: Option<(&'static str, bool)>,
    },
    Groups {
        groups: Vec<GroupRow>,
        people: Vec<GroupPerson>,
        editor: GroupEditorForm,
        notice: Option<(&'static str, bool)>,
    },
    Plugins {
        roles: Vec<RoleChoice>,
        selected_role: Option<RoleChoice>,
        rows: Vec<PluginRowView>,
        warning: Option<PluginDependencyWarning>,
        notice: Option<(&'static str, bool)>,
    },
    ViewAs {
        people: Vec<RoleMember>,
        preview: Option<ViewAsPreview>,
        selected: Option<Uuid>,
        notice: Option<(&'static str, bool)>,
    },
    Activity {
        page: ActivityPage,
        has_previous: bool,
    },
    GdprTools {
        settings: Option<GdprSettingsTools>,
        people: Option<GdprPeopleTools>,
        consent_active: usize,
        consent_total: usize,
    },
    GdprRetention {
        rules: Vec<RetentionRuleView>,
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
    PluginScreen(&'static str, backbone_core::screens::Screen),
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

fn plugin_label(kit: &Kit, id: &str) -> String {
    backbone_core::plugin::registry()
        .ok()
        .and_then(|all| all.get(id))
        .and_then(|plugin| kit.text(&plugin.name).ok())
        .unwrap_or_else(|| {
            debug_assert!(false, "missing plugin label: {id}");
            plain(id)
        })
}

fn role_capability_label(kit: &Kit, capability: &str) -> String {
    let key = format!("cap-{}", capability.replace('.', "-"));
    kit.text(&key).unwrap_or_else(|_| {
        debug_assert!(false, "missing label: {key}");
        plain(capability)
    })
}

fn role_level_label(kit: &Kit, level: RoleLevel) -> String {
    let key = match level {
        RoleLevel::Off => "roles-level-off",
        RoleLevel::Own => "roles-level-own",
        RoleLevel::Team => "roles-level-team",
        RoleLevel::All => "roles-level-all",
    };
    kit.text(key).unwrap_or_else(|_| {
        debug_assert!(false, "missing label: {key}");
        String::new()
    })
}

fn person_status_label(kit: &Kit, status: &str) -> String {
    let key = match status {
        "active" => "people-status-active",
        "invited" => "people-status-invited",
        _ => "people-status-inactive",
    };
    kit.text(key).unwrap_or_else(|_| {
        debug_assert!(false, "missing label: {key}");
        plain(status)
    })
}

fn retention_type_label(kit: &Kit, kind: RetentionDataType) -> String {
    let key = format!("retention-type-{}", kind.as_str());
    kit.text(&key).unwrap_or_else(|_| {
        debug_assert!(false, "missing label: {key}");
        plain(kind.as_str())
    })
}

fn capability_groups(kit: &Kit) -> Vec<(String, Vec<String>)> {
    let core_label = kit.text("roles-group-core").unwrap_or_else(|_| {
        debug_assert!(false, "missing label: roles-group-core");
        String::new()
    });
    let mut groups = vec![(
        core_label,
        vec![
            "admin.people".to_owned(),
            "admin.roles".to_owned(),
            "admin.settings".to_owned(),
        ],
    )];
    if let Ok(registry) = backbone_core::plugin::registry() {
        for plugin in registry.values() {
            groups.push((
                plugin_label(kit, &plugin.id),
                plugin
                    .capabilities
                    .iter()
                    .map(|cap| cap.id.clone())
                    .collect(),
            ));
        }
    }
    groups
}

fn plugin_rows(kit: &Kit, statuses: Vec<RolePluginStatus>) -> Vec<PluginRowView> {
    let registry = backbone_core::plugin::registry().ok();
    statuses
        .into_iter()
        .map(|status| {
            let mut requires = Vec::new();
            let mut dependents = Vec::new();
            if let Some(all) = registry {
                if let Some(manifest) = all.get(&status.plugin) {
                    requires = manifest
                        .prerequisites()
                        .map(|id| plugin_label(kit, id))
                        .collect();
                    requires.sort();
                }
                dependents = all
                    .values()
                    .filter(|other| other.prerequisites().any(|id| id == status.plugin))
                    .map(|other| plugin_label(kit, &other.id))
                    .collect();
                dependents.sort();
            }
            PluginRowView {
                label: plugin_label(kit, &status.plugin),
                id: status.plugin,
                company_enabled: status.company_enabled,
                available: status.available,
                requires,
                dependents,
            }
        })
        .collect()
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

fn activity_actor_text(kit: &Kit, actor: ActorRef) -> String {
    match actor {
        ActorRef::System => kit.text("activity-actor-system").unwrap_or_else(|_| {
            debug_assert!(false, "missing label: activity-actor-system");
            "System".to_owned()
        }),
        ActorRef::Person(id) => {
            let id_text = id.to_string();
            kit.text_with("activity-actor-person", &[("id", &id_text)])
                .unwrap_or_else(|_| {
                    debug_assert!(false, "missing label: activity-actor-person");
                    id_text
                })
        }
    }
}

fn activity_action_key(action: ActivityAction) -> &'static str {
    match action {
        ActivityAction::CompanyInstalled => "activity-action-company-installed",
        ActivityAction::SessionStarted => "activity-action-session-started",
        ActivityAction::SessionEnded => "activity-action-session-ended",
        ActivityAction::ResetRequested => "activity-action-reset-requested",
        ActivityAction::ResetClaimed => "activity-action-reset-claimed",
        ActivityAction::ResetDelivered => "activity-action-reset-delivered",
        ActivityAction::ResetCleaned => "activity-action-reset-cleaned",
        ActivityAction::PasswordChanged => "activity-action-password-changed",
        ActivityAction::PersonExportedSelf => "activity-action-person-exported-self",
        ActivityAction::PersonExportedAdmin => "activity-action-person-exported-admin",
        ActivityAction::ConsentRecorded => "activity-action-consent-recorded",
        ActivityAction::ConsentWithdrawn => "activity-action-consent-withdrawn",
        ActivityAction::RegionalSaved => "activity-action-regional-saved",
        ActivityAction::PersonInvited => "activity-action-person-invited",
        ActivityAction::InvitationResent => "activity-action-invitation-resent",
        ActivityAction::InvitationSetupStarted => "activity-action-invitation-started",
        ActivityAction::InvitationAccepted => "activity-action-invitation-accepted",
        ActivityAction::InvitationCleaned => "activity-action-invitation-cleaned",
        ActivityAction::PersonDeactivated => "activity-action-person-deactivated",
        ActivityAction::PersonErased => "activity-action-person-erased",
        ActivityAction::PersonHoldChanged => "activity-action-person-hold-changed",
        ActivityAction::RetentionSaved => "activity-action-retention-saved",
        ActivityAction::ProcessingActivitySaved => "activity-action-processing-activity-saved",
        ActivityAction::ProcessingRegisterExported => {
            "activity-action-processing-register-exported"
        }
        ActivityAction::BreachRecorded => "activity-action-breach-recorded",
        ActivityAction::BreachRevised => "activity-action-breach-revised",
        ActivityAction::BreachRegisterExported => "activity-action-breach-register-exported",
        ActivityAction::DpiaRecorded => "activity-action-dpia-recorded",
        ActivityAction::DpiaRevised => "activity-action-dpia-revised",
        ActivityAction::DpiaRegisterExported => "activity-action-dpia-register-exported",
        ActivityAction::RoleSaved => "activity-action-role-saved",
        ActivityAction::RoleAssigned => "activity-action-role-assigned",
        ActivityAction::GroupSaved => "activity-action-group-saved",
        ActivityAction::GroupMemberChanged => "activity-action-group-member-changed",
        ActivityAction::ViewedAs => "activity-action-viewed-as",
        ActivityAction::PluginToggled => "activity-action-plugin-toggled",
        ActivityAction::PluginRoleChanged => "activity-action-plugin-role-changed",
        ActivityAction::BrandUpdated => "activity-action-brand-updated",
        ActivityAction::Unknown => "activity-action-unknown",
    }
}

fn activity_sentence(kit: &Kit, entry: &ActivityEntry) -> String {
    let key = activity_action_key(entry.action);
    let actor = activity_actor_text(kit, entry.actor);
    let subject = entry.subject.to_string();
    kit.text_with(key, &[("actor", &actor), ("subject", &subject)])
        .unwrap_or_else(|_| {
            debug_assert!(false, "missing label: {key}");
            format!("{actor} ({subject})")
        })
}

fn activity_time(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 20
        && bytes[10] == b'T'
        && bytes.ends_with(b"Z")
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && bytes[11..13].iter().all(u8::is_ascii_digit)
        && bytes[13] == b':'
        && bytes[14..16].iter().all(u8::is_ascii_digit)
        && bytes[16] == b':'
        && bytes[17..19].iter().all(u8::is_ascii_digit)
    {
        format!("{} {} UTC", &value[..10], &value[11..19])
    } else {
        value.to_owned()
    }
}

fn document(
    kit: &Kit,
    overrides: &BrandOverride,
    theme: shell::Look,
    page: Page,
) -> impl IntoView + use<> {
    // A missing label renders blank in production, so it fails loudly in debug and test
    // builds, where `every_screen_renders_with_every_label_present` renders each page.
    let t = |key: &str| {
        kit.text(key).unwrap_or_else(|_| {
            debug_assert!(false, "missing label: {key}");
            String::new()
        })
    };
    let t_with = |key: &str, vars: &[(&str, &str)]| {
        kit.text_with(key, vars).unwrap_or_else(|_| {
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
        Page::PluginScreen(_, screen) => t(screen.title),
        Page::Menu => t("nav-menu"),
        Page::Signed(..) => String::new(),
        Page::Reset(..) => t("reset-title"),
        Page::InviteStart(..) | Page::InviteComplete { .. } | Page::InviteCompleteError => {
            t("invite-title")
        }
        Page::Region(..) => t("regional"),
        Page::Brand(..) => t("admin-brand"),
        Page::People { .. } => t("admin-people"),
        Page::Roles { .. } => t("admin-roles"),
        Page::Groups { .. } => t("admin-groups"),
        Page::Plugins { .. } => t("admin-plugins"),
        Page::ViewAs { .. } => t("admin-view-as"),
        Page::Activity { .. } => t("admin-activity"),
        Page::GdprTools { .. } => t("admin-gdpr"),
        Page::GdprRetention { .. } => t("gdpr-retention-title"),
        Page::Consent(..) => t("consent-title"),
        Page::Error(_) => t("unavailable"),
    };
    let active = match &page {
        Page::Region(..) => "/settings/region".to_owned(),
        Page::Brand(..) => "/admin/brand".to_owned(),
        Page::People { .. } => "/admin/people".to_owned(),
        Page::Roles { .. } => "/admin/roles".to_owned(),
        Page::Groups { .. } => "/admin/groups".to_owned(),
        Page::Plugins { .. } => "/admin/plugins".to_owned(),
        Page::ViewAs { .. } => "/admin/view-as".to_owned(),
        Page::Activity { .. } => "/admin/activity".to_owned(),
        Page::GdprTools { .. } => "/admin/gdpr".to_owned(),
        Page::GdprRetention { .. } => "/admin/gdpr/retention".to_owned(),
        Page::Consent(..) => "/gdpr/consent".to_owned(),
        Page::Plugin(id) | Page::PluginScreen(id, _) => format!("/app/{id}"),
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
        Page::InviteStart(failed) => view! {
            <p class="text-base-content/80">{t("invite-start-info")}</p>
            {failed.then(|| view! { <p role="alert" class="alert alert-error">{t("invite-start-error")}</p> })}
            <form method="post" class="grid gap-5" action="/accept-invite">
                <label class="grid gap-2 text-sm font-semibold">{t("email")}
                    <input class="input w-full" type="email" autocomplete="username" name="email" maxlength="254" required/>
                </label>
                <label class="grid gap-2 text-sm font-semibold">{t("invite-code")}
                    <input class="input w-full font-mono" name="code" autocomplete="off" maxlength="64" required/>
                </label>
                <button class="btn btn-primary w-full" type="submit">{t("invite-continue")}</button>
            </form>
            <a class="link link-primary" href="/sign-in">{t("sign-in")}</a>
        }.into_any(),
        Page::InviteComplete { email, challenge, secret } => view! {
            <p class="text-base-content/80">{t("invite-complete-info")}</p>
            <div class="rounded-box border border-base-300 bg-base-100 p-4 grid gap-2">
                <p class="text-sm font-semibold">{t("invite-secret-label")}</p>
                <code class="font-mono text-sm break-all select-all">{secret}</code>
                <p class="text-sm text-base-content/80">{t("invite-secret-hint")}</p>
            </div>
            <form method="post" class="grid gap-5" action="/accept-invite/complete">
                <input type="hidden" name="email" value=email/>
                <input type="hidden" name="challenge" value=challenge/>
                <label class="grid gap-2 text-sm font-semibold">{t("authenticator-code")}
                    <input class="input w-full tracking-widest" name="totp" inputmode="numeric" autocomplete="one-time-code" minlength="6" maxlength="6" pattern="[0-9]{6}" required/>
                    <span class="font-normal text-base-content/80">{t("code-hint")}</span>
                </label>
                <label class="grid gap-2 text-sm font-semibold">{t("new-password")}
                    <input class="input w-full" name="password" type="password" autocomplete="new-password" minlength="15" maxlength="256" required/>
                </label>
                <button class="btn btn-primary w-full" type="submit">{t("invite-activate")}</button>
            </form>
            <a class="link link-primary" href="/sign-in">{t("sign-in")}</a>
        }.into_any(),
        Page::InviteCompleteError => view! {
            <p role="alert" class="alert alert-error">{t("invite-complete-error")}</p>
            <a class="btn btn-primary w-full" href="/accept-invite">{t("invite-start-again")}</a>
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
                    let resend_action = format!("/admin/people/{}/resend", person.id);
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
                                    {(person.status == "invited").then(|| view! {
                                        <form action=resend_action method="post" class="grid min-w-0">
                                            <button class="btn btn-outline btn-sm w-full sm:w-auto" type="submit">{t("people-resend")}</button>
                                        </form>
                                    })}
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
        Page::Roles {
            roles,
            people,
            editor,
            notice,
        } => {
            let cards = if roles.is_empty() {
                shell::empty_state(t("roles-empty-title"), t("roles-empty-text")).into_any()
            } else {
                let items = roles
                    .iter()
                    .map(|card| {
                        let count = card.members.to_string();
                        let members_badge = kit
                            .text_with("roles-card-members", &[("count", &count)])
                            .unwrap_or_else(|_| {
                                debug_assert!(false, "missing label: roles-card-members");
                                count.clone()
                            });
                        let is_editing = editor.id == Some(card.id);
                        let body = if card.superadmin {
                            view! {
                                <p class="text-sm text-base-content/80">{t("roles-owner-note")}</p>
                            }
                            .into_any()
                        } else {
                            let grid_summary = if card.grid.is_empty() {
                                view! {
                                    <p class="text-sm text-base-content/80">{t("roles-card-no-access")}</p>
                                }
                                .into_any()
                            } else {
                                let cells = card
                                    .grid
                                    .iter()
                                    .map(|cell| {
                                        let cap_text = role_capability_label(kit, &cell.capability);
                                        let level_text = role_level_label(kit, cell.level);
                                        let summary = if card
                                            .owner_restricted
                                            .iter()
                                            .any(|c| c == &cell.capability)
                                        {
                                            kit.text_with(
                                                "roles-cell-owner-restricted",
                                                &[("capability", &cap_text)],
                                            )
                                            .unwrap_or_else(|_| {
                                                debug_assert!(
                                                    false,
                                                    "missing label: roles-cell-owner-restricted"
                                                );
                                                format!("{cap_text}: {level_text}")
                                            })
                                        } else {
                                            kit.text_with(
                                                "roles-cell-summary",
                                                &[
                                                    ("capability", &cap_text),
                                                    ("level", &level_text),
                                                ],
                                            )
                                            .unwrap_or_else(|_| {
                                                debug_assert!(
                                                    false,
                                                    "missing label: roles-cell-summary"
                                                );
                                                format!("{cap_text}: {level_text}")
                                            })
                                        };
                                        view! {
                                            <li class="badge badge-outline h-auto max-w-full whitespace-normal py-1 text-left">
                                                {summary}
                                            </li>
                                        }
                                    })
                                    .collect_view();
                                view! { <ul class="flex flex-wrap gap-2">{cells}</ul> }.into_any()
                            };
                            let restricted_note = (!card.owner_restricted.is_empty()).then(|| {
                                let plugins_href = format!("/admin/plugins?role={}", card.id);
                                view! {
                                    <p class="text-sm text-base-content/80 flex flex-wrap items-center gap-2">
                                        <span>{t("roles-card-owner-restricted-note")}</span>
                                        <a class="link link-primary" href=plugins_href>{t("roles-restore-in-plugins")}</a>
                                    </p>
                                }
                            });
                            let role_members: Vec<&RoleMember> = people
                                .iter()
                                .filter(|p| p.role_ids.contains(&card.id))
                                .collect();
                            let member_list = if role_members.is_empty() {
                                view! {
                                    <p class="text-sm text-base-content/80">{t("roles-card-members-none")}</p>
                                }
                                .into_any()
                            } else {
                                let rows = role_members
                                    .into_iter()
                                    .map(|member| {
                                        let status = person_status_label(kit, &member.status);
                                        let label = format!("{} ({status})", member.name);
                                        let aria = kit
                                            .text_with(
                                                "roles-remove-member-label",
                                                &[
                                                    ("role", &card.name),
                                                    ("person", &member.name),
                                                ],
                                            )
                                            .unwrap_or_else(|_| {
                                                debug_assert!(
                                                    false,
                                                    "missing label: roles-remove-member-label"
                                                );
                                                t("roles-remove-member")
                                            });
                                        view! {
                                            <li class="flex flex-wrap items-center justify-between gap-2 rounded-box border border-base-300 bg-base-200 px-3 py-2 text-sm">
                                                <span class="min-w-0 wrap-anywhere">{label}</span>
                                                <form method="post" action="/admin/roles/assign" class="shrink-0">
                                                    <input type="hidden" name="person" value=member.id.to_string()/>
                                                    <input type="hidden" name="role" value=card.id.to_string()/>
                                                    <input type="hidden" name="assigned" value="false"/>
                                                    <button class="btn btn-outline btn-xs min-h-8" type="submit" aria-label=aria>
                                                        {t("roles-remove-member")}
                                                    </button>
                                                </form>
                                            </li>
                                        }
                                    })
                                    .collect_view();
                                view! { <ul class="grid min-w-0 gap-2">{rows}</ul> }.into_any()
                            };
                            let edit_href = format!("/admin/roles?role={}", card.id);
                            view! {
                                {grid_summary}
                                {restricted_note}
                                <div class="grid min-w-0 gap-2">
                                    <p class="text-sm font-semibold">{t("roles-card-members-label")}</p>
                                    {member_list}
                                </div>
                                <div class="flex flex-wrap gap-2">
                                    <a class="btn btn-outline btn-sm w-full sm:w-auto" href=edit_href>
                                        {t("roles-edit-button")}
                                    </a>
                                </div>
                            }
                            .into_any()
                        };
                        view! {
                            <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                                <div class="flex flex-wrap items-center gap-2">
                                    <h3 class="text-lg font-semibold wrap-anywhere">{card.name.clone()}</h3>
                                    {card.superadmin.then(|| view! {
                                        <span class="badge badge-outline">{t("roles-badge-owner")}</span>
                                    })}
                                    <span class="badge badge-outline h-auto max-w-full whitespace-normal py-1">{members_badge}</span>
                                    {is_editing.then(|| view! {
                                        <span class="badge badge-primary h-auto max-w-full whitespace-normal py-1">{t("roles-editing-badge")}</span>
                                    })}
                                </div>
                                {body}
                            </li>
                        }
                    })
                    .collect_view();
                view! { <ul class="grid min-w-0 gap-4">{items}</ul> }.into_any()
            };

            let editor_title = match editor.id {
                Some(_) => kit
                    .text_with("roles-edit-title", &[("name", &editor.name)])
                    .unwrap_or_else(|_| {
                        debug_assert!(false, "missing label: roles-edit-title");
                        editor.name.clone()
                    }),
                None => t("roles-create-title"),
            };
            let editor_id_value = editor.id.map(|id| id.to_string()).unwrap_or_default();
            let grid_groups = capability_groups(kit)
                .into_iter()
                .map(|(group_title, caps)| {
                    let rows = caps
                        .into_iter()
                        .map(|cap| {
                            let cap_label = role_capability_label(kit, &cap);
                            if editor.is_owner_restricted(&cap) {
                                let select_id = format!("locked-{cap}");
                                let plugins_href = editor
                                    .id
                                    .map(|id| format!("/admin/plugins?role={id}"))
                                    .unwrap_or_else(|| "/admin/plugins".to_owned());
                                view! {
                                    <div class="rounded-box border border-base-300 bg-base-200/60 p-3 grid min-w-0 gap-2 text-sm font-medium sm:flex sm:items-center sm:justify-between sm:gap-4">
                                        <div class="grid min-w-0 gap-1">
                                            <label for=select_id.clone() class="min-w-0 wrap-anywhere">{cap_label}</label>
                                            <p class="text-xs font-normal text-base-content/80 flex flex-wrap items-center gap-2">
                                                <span>{t("roles-cell-owner-locked")}</span>
                                                <a class="link link-primary" href=plugins_href>{t("roles-restore-in-plugins")}</a>
                                            </p>
                                        </div>
                                        <select id=select_id disabled class="select select-sm w-full min-w-0 sm:w-44 shrink-0">
                                            <option value="off" selected>{t("roles-level-off")}</option>
                                        </select>
                                    </div>
                                }
                                .into_any()
                            } else {
                                let field_name = format!("perm:{cap}");
                                let current = editor.level_value(&cap);
                                view! {
                                    <label class="rounded-box border border-base-300 p-3 grid min-w-0 gap-2 text-sm font-medium sm:flex sm:items-center sm:justify-between sm:gap-4">
                                        <span class="min-w-0 wrap-anywhere">{cap_label}</span>
                                        <select name=field_name class="select select-sm w-full min-w-0 sm:w-44 shrink-0">
                                            <option value="unset" selected=current == "unset">{t("roles-level-unset")}</option>
                                            <option value="off" selected=current == "off">{t("roles-level-off")}</option>
                                            <option value="own" selected=current == "own">{t("roles-level-own")}</option>
                                            <option value="team" selected=current == "team">{t("roles-level-team")}</option>
                                            <option value="all" selected=current == "all">{t("roles-level-all")}</option>
                                        </select>
                                    </label>
                                }
                                .into_any()
                            }
                        })
                        .collect_view();
                    view! {
                        <div class="grid min-w-0 gap-2">
                            <h3 class="text-base font-semibold wrap-anywhere">{group_title}</h3>
                            <div class="grid min-w-0 gap-2">{rows}</div>
                        </div>
                    }
                })
                .collect_view();

            let editable_roles: Vec<&RoleCard> =
                roles.iter().filter(|r| !r.superadmin).collect();
            let assign_body = if editable_roles.is_empty() {
                view! {
                    <p class="text-sm text-base-content/80">{t("roles-assign-no-roles")}</p>
                }
                .into_any()
            } else if people.is_empty() {
                view! {
                    <p class="text-sm text-base-content/80">{t("roles-assign-no-people")}</p>
                }
                .into_any()
            } else {
                let person_options = people
                    .iter()
                    .map(|person| {
                        let status = person_status_label(kit, &person.status);
                        let label = format!("{} ({status})", person.name);
                        view! {
                            <option value=person.id.to_string()>{label}</option>
                        }
                    })
                    .collect_view();
                let role_options = editable_roles
                    .iter()
                    .map(|role| {
                        view! {
                            <option value=role.id.to_string() selected=editor.id == Some(role.id)>
                                {role.name.clone()}
                            </option>
                        }
                    })
                    .collect_view();
                view! {
                    <form method="post" action="/admin/roles/assign" class="grid min-w-0 gap-4">
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("roles-assign-person")}
                            <select name="person" class="select w-full min-w-0" required>
                                {person_options}
                            </select>
                        </label>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("roles-assign-role")}
                            <select name="role" class="select w-full min-w-0" required>
                                {role_options}
                            </select>
                        </label>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("roles-assign-action")}
                            <select name="assigned" class="select w-full min-w-0" required>
                                <option value="true" selected>{t("roles-assign-give")}</option>
                                <option value="false">{t("roles-assign-take")}</option>
                            </select>
                        </label>
                        <button class="btn btn-primary w-full sm:w-auto" type="submit">
                            {t("roles-assign-submit")}
                        </button>
                    </form>
                }
                .into_any()
            };

            view! {
                <p class="text-base-content/80">{t("roles-info")}</p>
                {notice.map(|(key, is_error)| shell::toast(t(key), is_error))}
                <section class="grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("roles-cards-title")}</h2>
                    {cards}
                </section>
                <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-4">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                        <h2 class="text-xl font-semibold wrap-anywhere">{editor_title}</h2>
                        {editor.id.is_some().then(|| view! {
                            <a class="link link-primary text-sm" href="/admin/roles">{t("roles-new-link")}</a>
                        })}
                    </div>
                    <form method="post" action="/admin/roles/save" class="grid min-w-0 gap-4">
                        <input type="hidden" name="role_id" value=editor_id_value/>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("roles-name-label")}
                            <input class="input w-full min-w-0" name="name" type="text" maxlength="60" value=editor.name.clone() required/>
                            <span class="font-normal text-base-content/80">{t("roles-name-hint")}</span>
                        </label>
                        <fieldset class="grid min-w-0 gap-4">
                            <legend class="text-base font-semibold">{t("roles-grid-title")}</legend>
                            <p class="text-sm text-base-content/80">{t("roles-grid-hint")}</p>
                            {grid_groups}
                        </fieldset>
                        <button class="btn btn-primary w-full sm:w-auto" type="submit">{t("roles-save-submit")}</button>
                    </form>
                </section>
                <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("roles-assign-title")}</h2>
                    {assign_body}
                </section>
            }
            .into_any()
        },
        Page::Groups {
            groups,
            people,
            editor,
            notice,
        } => {
            let cards = if groups.is_empty() {
                shell::empty_state(t("groups-empty-title"), t("groups-empty-text")).into_any()
            } else {
                let items = groups
                    .iter()
                    .map(|group| {
                        let count = group.members.len().to_string();
                        let members_badge = kit
                            .text_with("groups-card-members", &[("count", &count)])
                            .unwrap_or_else(|_| {
                                debug_assert!(false, "missing label: groups-card-members");
                                count
                            });
                        let is_editing = editor.id == Some(group.id);
                        let member_list = if group.members.is_empty() {
                            view! {
                                <p class="text-sm text-base-content/80">{t("groups-card-members-none")}</p>
                            }
                            .into_any()
                        } else {
                            let rows = group
                                .members
                                .iter()
                                .map(|member| {
                                    let status = person_status_label(kit, &member.status);
                                    let label = format!("{} ({status})", member.name);
                                    let aria = kit
                                        .text_with(
                                            "groups-remove-member-label",
                                            &[("person", &member.name), ("group", &group.name)],
                                        )
                                        .unwrap_or_else(|_| {
                                            debug_assert!(
                                                false,
                                                "missing label: groups-remove-member-label"
                                            );
                                            t("groups-remove-member")
                                        });
                                    view! {
                                        <li class="flex flex-wrap items-center justify-between gap-2 rounded-box border border-base-300 bg-base-200 px-3 py-2 text-sm">
                                            <span class="min-w-0 wrap-anywhere">{label}</span>
                                            <form method="post" action="/admin/groups/member" class="shrink-0">
                                                <input type="hidden" name="group" value=group.id.to_string()/>
                                                <input type="hidden" name="person" value=member.id.to_string()/>
                                                <input type="hidden" name="member" value="false"/>
                                                <button class="btn btn-outline btn-xs min-h-8" type="submit" aria-label=aria>
                                                    {t("groups-remove-member")}
                                                </button>
                                            </form>
                                        </li>
                                    }
                                })
                                .collect_view();
                            view! { <ul class="grid min-w-0 gap-2">{rows}</ul> }.into_any()
                        };
                        let edit_href = format!("/admin/groups?group={}", group.id);
                        view! {
                            <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                                <div class="flex flex-wrap items-center gap-2">
                                    <h3 class="text-lg font-semibold wrap-anywhere">{group.name.clone()}</h3>
                                    <span class="badge badge-outline h-auto max-w-full whitespace-normal py-1">{members_badge}</span>
                                    {is_editing.then(|| view! {
                                        <span class="badge badge-primary h-auto max-w-full whitespace-normal py-1">{t("groups-editing-badge")}</span>
                                    })}
                                </div>
                                <div class="grid min-w-0 gap-2">
                                    <p class="text-sm font-semibold">{t("groups-card-members-label")}</p>
                                    {member_list}
                                </div>
                                <div class="flex flex-wrap gap-2">
                                    <a class="btn btn-outline btn-sm w-full sm:w-auto" href=edit_href>
                                        {t("groups-edit-button")}
                                    </a>
                                </div>
                            </li>
                        }
                    })
                    .collect_view();
                view! { <ul class="grid min-w-0 gap-4">{items}</ul> }.into_any()
            };

            let editor_title = match editor.id {
                Some(_) => kit
                    .text_with("groups-edit-title", &[("name", &editor.name)])
                    .unwrap_or_else(|_| {
                        debug_assert!(false, "missing label: groups-edit-title");
                        editor.name.clone()
                    }),
                None => t("groups-create-title"),
            };
            let editor_id_value = editor.id.map(|id| id.to_string()).unwrap_or_default();

            let member_body = if groups.is_empty() {
                view! {
                    <p class="text-sm text-base-content/80">{t("groups-member-no-groups")}</p>
                }
                .into_any()
            } else if people.is_empty() {
                view! {
                    <p class="text-sm text-base-content/80">{t("groups-member-no-people")}</p>
                }
                .into_any()
            } else {
                let person_options = people
                    .iter()
                    .map(|person| {
                        let status = person_status_label(kit, &person.status);
                        let label = format!("{} ({status})", person.name);
                        view! {
                            <option value=person.id.to_string()>{label}</option>
                        }
                    })
                    .collect_view();
                let group_options = groups
                    .iter()
                    .map(|group| {
                        view! {
                            <option value=group.id.to_string() selected=editor.id == Some(group.id)>
                                {group.name.clone()}
                            </option>
                        }
                    })
                    .collect_view();
                view! {
                    <form method="post" action="/admin/groups/member" class="grid min-w-0 gap-4">
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("groups-member-person")}
                            <select name="person" class="select w-full min-w-0" required>
                                {person_options}
                            </select>
                        </label>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("groups-member-group")}
                            <select name="group" class="select w-full min-w-0" required>
                                {group_options}
                            </select>
                        </label>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("groups-member-action")}
                            <select name="member" class="select w-full min-w-0" required>
                                <option value="true" selected>{t("groups-member-add")}</option>
                                <option value="false">{t("groups-member-remove")}</option>
                            </select>
                        </label>
                        <button class="btn btn-primary w-full sm:w-auto" type="submit">
                            {t("groups-member-submit")}
                        </button>
                    </form>
                }
                .into_any()
            };

            view! {
                <p class="text-base-content/80">{t("groups-info")}</p>
                {notice.map(|(key, is_error)| shell::toast(t(key), is_error))}
                <section class="grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("groups-list-title")}</h2>
                    {cards}
                </section>
                <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-4">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                        <h2 class="text-xl font-semibold wrap-anywhere">{editor_title}</h2>
                        {editor.id.is_some().then(|| view! {
                            <a class="link link-primary text-sm" href="/admin/groups">{t("groups-new-link")}</a>
                        })}
                    </div>
                    <form method="post" action="/admin/groups/save" class="grid min-w-0 gap-4">
                        <input type="hidden" name="group_id" value=editor_id_value/>
                        <label class="grid min-w-0 gap-2 text-sm font-semibold">{t("groups-name-label")}
                            <input class="input w-full min-w-0" name="name" type="text" maxlength="60" value=editor.name.clone() required/>
                            <span class="font-normal text-base-content/80">{t("groups-name-hint")}</span>
                        </label>
                        <button class="btn btn-primary w-full sm:w-auto" type="submit">{t("groups-save-submit")}</button>
                    </form>
                </section>
                <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("groups-member-title")}</h2>
                    {member_body}
                </section>
            }
            .into_any()
        },
        Page::Plugins {
            roles,
            selected_role,
            rows,
            warning,
            notice,
        } => {
            let body = match selected_role {
                None => shell::empty_state(t("plugins-empty-title"), t("plugins-empty-text"))
                    .into_any(),
                Some(role) => {
                    let role_id_str = role.id.to_string();
                    let role_options = roles
                        .iter()
                        .map(|choice| {
                            let count = choice.members.to_string();
                            let label = kit
                                .text_with(
                                    "plugins-role-members",
                                    &[("name", &choice.name), ("count", &count)],
                                )
                                .unwrap_or_else(|_| {
                                    debug_assert!(false, "missing label: plugins-role-members");
                                    choice.name.clone()
                                });
                            view! {
                                <option value=choice.id.to_string() selected=choice.id == role.id>{label}</option>
                            }
                        })
                        .collect_view();
                    let warning_view = warning.map(|w| {
                        let targets = w.targets.join(", ");
                        let key = if w.available {
                            "plugins-warning-restore"
                        } else {
                            "plugins-warning-restrict"
                        };
                        let text = kit
                            .text_with(
                                key,
                                &[
                                    ("plugin", &w.plugin_label),
                                    ("role", &w.role_name),
                                    ("targets", &targets),
                                ],
                            )
                            .unwrap_or_else(|_| {
                                debug_assert!(false, "missing label: {key}");
                                targets.clone()
                            });
                        let cancel_href = format!("/admin/plugins?role={}", w.role_id);
                        view! {
                            <section role="region" aria-labelledby="plugins-warning-title" class="rounded-box border-2 border-warning bg-base-100 p-4 grid min-w-0 gap-3">
                                <h2 id="plugins-warning-title" class="text-lg font-semibold">{t("plugins-warning-title")}</h2>
                                <p class="text-sm text-base-content/90 wrap-anywhere">{text}</p>
                                <div class="flex flex-col gap-2 sm:flex-row sm:items-center">
                                    <form method="post" action="/admin/plugins">
                                        <input type="hidden" name="role_id" value=w.role_id.to_string()/>
                                        <input type="hidden" name="plugin" value=w.plugin_id/>
                                        <input type="hidden" name="available" value=if w.available { "true" } else { "false" }/>
                                        <input type="hidden" name="acknowledged" value="true"/>
                                        <button class="btn btn-primary w-full sm:w-auto" type="submit">{t("plugins-warning-confirm")}</button>
                                    </form>
                                    <a class="btn btn-outline w-full sm:w-auto" href=cancel_href>{t("plugins-warning-cancel")}</a>
                                </div>
                            </section>
                        }
                    });
                    let list_title = kit
                        .text_with("plugins-list-title", &[("role", &role.name)])
                        .unwrap_or_else(|_| {
                            debug_assert!(false, "missing label: plugins-list-title");
                            role.name.clone()
                        });
                    let plugin_cards = rows
                        .iter()
                        .map(|row| {
                            let role_badge = if row.available {
                                t("plugins-role-allowed")
                            } else {
                                t("plugins-role-restricted")
                            };
                            let company_badge = if row.company_enabled {
                                t("plugins-company-on")
                            } else {
                                t("plugins-company-off")
                            };
                            let requires_line = (!row.requires.is_empty()).then(|| {
                                let items = row.requires.join(", ");
                                kit.text_with("plugins-requires", &[("items", &items)])
                                    .unwrap_or_else(|_| {
                                        debug_assert!(false, "missing label: plugins-requires");
                                        items
                                    })
                            });
                            let dependents_line = (!row.dependents.is_empty()).then(|| {
                                let items = row.dependents.join(", ");
                                kit.text_with("plugins-dependents", &[("items", &items)])
                                    .unwrap_or_else(|_| {
                                        debug_assert!(false, "missing label: plugins-dependents");
                                        items
                                    })
                            });
                            let action_key = if row.available {
                                "plugins-action-restrict"
                            } else {
                                "plugins-action-restore"
                            };
                            let action_label = kit
                                .text_with(action_key, &[("plugin", &row.label)])
                                .unwrap_or_else(|_| {
                                    debug_assert!(false, "missing label: {action_key}");
                                    row.label.clone()
                                });
                            let btn_class = if row.available {
                                "btn btn-outline btn-sm w-full sm:w-auto"
                            } else {
                                "btn btn-primary btn-sm w-full sm:w-auto"
                            };
                            view! {
                                <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3 sm:flex sm:items-center sm:justify-between">
                                    <div class="grid min-w-0 gap-1">
                                        <div class="flex flex-wrap items-center gap-2">
                                            <h3 class="text-lg font-semibold wrap-anywhere">{row.label.clone()}</h3>
                                            <span class="badge badge-outline h-auto max-w-full whitespace-normal py-1">{role_badge}</span>
                                            <span class="badge badge-outline h-auto max-w-full whitespace-normal py-1">{company_badge}</span>
                                        </div>
                                        {requires_line.map(|line| view! { <p class="text-sm text-base-content/80 wrap-anywhere">{line}</p> })}
                                        {dependents_line.map(|line| view! { <p class="text-sm text-base-content/80 wrap-anywhere">{line}</p> })}
                                    </div>
                                    <form method="post" action="/admin/plugins" class="shrink-0">
                                        <input type="hidden" name="role_id" value=role_id_str.clone()/>
                                        <input type="hidden" name="plugin" value=row.id.clone()/>
                                        <input type="hidden" name="available" value=if row.available { "false" } else { "true" }/>
                                        <input type="hidden" name="acknowledged" value="false"/>
                                        <button class=btn_class type="submit">{action_label}</button>
                                    </form>
                                </li>
                            }
                        })
                        .collect_view();
                    view! {
                        <form method="get" action="/admin/plugins" class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3 sm:flex sm:items-end">
                            <label class="grid min-w-0 flex-1 gap-2 text-sm font-semibold">{t("plugins-role-label")}
                                <select name="role" class="select w-full min-w-0">{role_options}</select>
                            </label>
                            <button class="btn btn-outline w-full sm:w-auto" type="submit">{t("plugins-role-choose")}</button>
                        </form>
                        {warning_view}
                        <section class="grid min-w-0 gap-4">
                            <h2 class="text-xl font-semibold wrap-anywhere">{list_title}</h2>
                            <ul class="grid min-w-0 gap-3">{plugin_cards}</ul>
                        </section>
                    }.into_any()
                }
            };
            view! {
                <p class="text-base-content/80">{t("plugins-info")}</p>
                {notice.map(|(key, is_error)| shell::toast(t(key), is_error))}
                {body}
            }
            .into_any()
        },
        Page::ViewAs {
            people,
            preview,
            selected,
            notice,
        } => {
            let selector = if people.is_empty() {
                shell::empty_state(t("view-as-empty-title"), t("view-as-empty-text")).into_any()
            } else {
                let options = people
                    .iter()
                    .map(|person| {
                        let status = person_status_label(kit, &person.status);
                        let label = format!("{} ({status})", person.name);
                        view! {
                            <option value=person.id.to_string() selected=selected == Some(person.id)>
                                {label}
                            </option>
                        }
                    })
                    .collect_view();
                view! {
                    <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-4">
                        <h2 class="text-xl font-semibold">{t("view-as-select-title")}</h2>
                        <form method="post" action="/admin/view-as" class="grid min-w-0 gap-3 sm:flex sm:items-end">
                            <label class="grid min-w-0 flex-1 gap-2 text-sm font-semibold">{t("view-as-person-label")}
                                <select name="person" class="select w-full min-w-0">{options}</select>
                            </label>
                            <button class="btn btn-primary w-full sm:w-auto" type="submit">{t("view-as-submit")}</button>
                        </form>
                    </section>
                }
                .into_any()
            };
            let preview_body = preview.map(|p| {
                let banner_title = kit
                    .text_with("view-as-banner-title", &[("name", &p.name)])
                    .unwrap_or_else(|_| {
                        debug_assert!(false, "missing label: view-as-banner-title");
                        p.name.clone()
                    });
                let status_label = person_status_label(kit, &p.status);
                let roles_text = if p.roles.is_empty() {
                    t("view-as-roles-none")
                } else {
                    p.roles.join(", ")
                };
                let status_note = match p.status.as_str() {
                    "invited" => Some(t("view-as-status-invited")),
                    "active" => None,
                    _ => Some(t("view-as-status-inactive")),
                };
                let available_plugins: Vec<&PluginView> =
                    p.plugins.iter().filter(|item| item.available).collect();
                let nav_items = if available_plugins.is_empty() {
                    shell::empty_state(t("view-as-nav-empty-title"), t("view-as-nav-empty-text"))
                        .into_any()
                } else {
                    let pills = available_plugins
                        .into_iter()
                        .map(|item| {
                            view! {
                                <li class="badge badge-outline h-auto max-w-full whitespace-normal py-1.5 px-3 font-medium">
                                    {plugin_label(kit, &item.plugin)}
                                </li>
                            }
                        })
                        .collect_view();
                    view! { <ul class="flex flex-wrap gap-2">{pills}</ul> }.into_any()
                };
                let plugin_rows = p
                    .plugins
                    .iter()
                    .map(|item| {
                        let badge_class = if item.available {
                            "badge badge-primary h-auto max-w-full whitespace-normal py-1"
                        } else {
                            "badge badge-outline h-auto max-w-full whitespace-normal py-1"
                        };
                        let badge_text = if item.available {
                            t("view-as-plugin-available")
                        } else {
                            t("view-as-plugin-unavailable")
                        };
                        view! {
                            <li class="rounded-box border border-base-300 bg-base-100 p-4 flex flex-wrap items-center justify-between gap-2">
                                <span class="font-semibold wrap-anywhere">{plugin_label(kit, &item.plugin)}</span>
                                <span class=badge_class>{badge_text}</span>
                            </li>
                        }
                    })
                    .collect_view();
                let cap_groups = capability_groups(kit)
                    .into_iter()
                    .map(|(group_title, caps)| {
                        let cells = caps
                            .into_iter()
                            .map(|cap| {
                                let level = p
                                    .capabilities
                                    .iter()
                                    .find(|c| c.capability == cap)
                                    .map_or(RoleLevel::Off, |c| c.level);
                                let cap_text = role_capability_label(kit, &cap);
                                let level_text = match level {
                                    RoleLevel::Off => t("view-as-level-off"),
                                    other => role_level_label(kit, other),
                                };
                                let summary = kit
                                    .text_with(
                                        "roles-cell-summary",
                                        &[("capability", &cap_text), ("level", &level_text)],
                                    )
                                    .unwrap_or_else(|_| {
                                        debug_assert!(false, "missing label: roles-cell-summary");
                                        format!("{cap_text}: {level_text}")
                                    });
                                view! {
                                    <li class="badge badge-outline h-auto max-w-full whitespace-normal py-1 text-left">
                                        {summary}
                                    </li>
                                }
                            })
                            .collect_view();
                        view! {
                            <div class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                                <h3 class="text-lg font-semibold wrap-anywhere">{group_title}</h3>
                                <ul class="flex flex-wrap gap-2">{cells}</ul>
                            </div>
                        }
                    })
                    .collect_view();
                view! {
                    <section role="region" aria-labelledby="view-as-banner-title" class="rounded-box border-2 border-primary bg-base-100 p-4 grid min-w-0 gap-3">
                        <div class="flex flex-wrap items-center gap-2">
                            <span class="badge badge-primary h-auto max-w-full whitespace-normal py-1">{t("view-as-banner-badge")}</span>
                            <span class="badge badge-outline">{status_label}</span>
                            {p.owner.then(|| view! {
                                <span class="badge badge-outline">{t("roles-badge-owner")}</span>
                            })}
                        </div>
                        <h2 id="view-as-banner-title" class="text-xl font-semibold wrap-anywhere">{banner_title}</h2>
                        <p class="text-sm text-base-content/90 wrap-anywhere">
                            <span class="font-semibold">{t("view-as-roles-label")}{": "}</span>
                            {roles_text}
                        </p>
                        <p class="text-sm text-base-content/90">{t("view-as-readonly-note")}</p>
                        {status_note.map(|note| view! {
                            <p class="text-sm text-base-content/80">{note}</p>
                        })}
                        <div class="flex flex-wrap gap-2">
                            <a class="btn btn-outline btn-sm w-full sm:w-auto" href="/admin/view-as">{t("view-as-exit")}</a>
                        </div>
                    </section>
                    <section class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                        <h2 class="text-xl font-semibold">{t("view-as-nav-title")}</h2>
                        <p class="text-sm text-base-content/80">{t("view-as-nav-info")}</p>
                        {nav_items}
                    </section>
                    <section class="grid min-w-0 gap-3">
                        <h2 class="text-xl font-semibold">{t("view-as-plugins-title")}</h2>
                        <ul class="grid min-w-0 gap-2">{plugin_rows}</ul>
                    </section>
                    <section class="grid min-w-0 gap-4">
                        <h2 class="text-xl font-semibold">{t("view-as-capabilities-title")}</h2>
                        {cap_groups}
                    </section>
                }
            });
            view! {
                <p class="text-base-content/80">{t("view-as-info")}</p>
                {notice.map(|(key, is_error)| shell::toast(t(key), is_error))}
                {preview_body}
                {selector}
            }
            .into_any()
        },
        Page::Activity { page, has_previous } => {
            let entries = if page.items.is_empty() {
                let (empty_title, empty_text) = if has_previous {
                    (
                        t("activity-empty-older-title"),
                        t("activity-empty-older-text"),
                    )
                } else {
                    (t("activity-empty-title"), t("activity-empty-text"))
                };
                shell::empty_state(empty_title, empty_text).into_any()
            } else {
                let items = page
                    .items
                    .iter()
                    .map(|entry| {
                        let sentence = activity_sentence(kit, entry);
                        let actor_ref = match entry.actor {
                            ActorRef::System => t("activity-actor-system"),
                            ActorRef::Person(id) => id.to_string(),
                        };
                        let occurred_text = activity_time(&entry.occurred_at);
                        let subject_ref = entry.subject.to_string();
                        view! {
                            <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-2">
                                <p class="font-medium wrap-anywhere">{sentence}</p>
                                <dl class="grid min-w-0 gap-1 text-sm text-base-content/80">
                                    <div class="flex flex-wrap items-baseline gap-x-2">
                                        <dt class="font-semibold">{t("activity-time-label")}</dt>
                                        <dd><time datetime=entry.occurred_at.clone()>{occurred_text}</time></dd>
                                    </div>
                                    <div class="flex flex-wrap items-baseline gap-x-2">
                                        <dt class="font-semibold">{t("activity-actor-label")}</dt>
                                        <dd class="min-w-0 wrap-anywhere font-mono text-xs">{actor_ref}</dd>
                                    </div>
                                    <div class="flex flex-wrap items-baseline gap-x-2">
                                        <dt class="font-semibold">{t("activity-target-label")}</dt>
                                        <dd class="min-w-0 wrap-anywhere font-mono text-xs">{subject_ref}</dd>
                                    </div>
                                </dl>
                            </li>
                        }
                    })
                    .collect_view();
                view! { <ol class="grid min-w-0 gap-3">{items}</ol> }.into_any()
            };
            view! {
                <p class="text-base-content/80">{t("activity-info")}</p>
                {entries}
                {(has_previous || page.next_before.is_some()).then(|| view! {
                    <nav aria-label=t("activity-pagination") class="flex flex-wrap items-center justify-between gap-3">
                        {has_previous.then(|| view! {
                            <a class="btn btn-outline btn-sm min-h-11" href="/admin/activity">{t("activity-newest")}</a>
                        })}
                        {page.next_before.map(|cursor| view! {
                            <a class="btn btn-outline btn-sm min-h-11 ml-auto" href=format!("/admin/activity?before={cursor}")>{t("activity-older")}</a>
                        })}
                    </nav>
                })}
            }
            .into_any()
        },
        Page::GdprTools {
            settings,
            people,
            consent_active,
            consent_total,
        } => {
            let link_class = "btn btn-outline btn-sm min-h-11 w-full sm:w-auto justify-self-start focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary";
            let registers_section = settings.map(|s| {
                let processing_card = {
                    let status_view = if s.processing_count == 0 {
                        view! {
                            <p class="text-sm text-base-content/80">{t("gdpr-processing-empty")}</p>
                            <a class=link_class href="/gdpr/processing-register.csv">{t("gdpr-processing-download")}</a>
                        }
                        .into_any()
                    } else if s.processing_count > processing::REGISTER_ROW_CAP {
                        view! {
                            <p class="text-sm text-base-content/80">{t("gdpr-register-too-large")}</p>
                        }
                        .into_any()
                    } else {
                        let count = s.processing_count.to_string();
                        view! {
                            <p class="text-sm font-medium">{t_with("gdpr-processing-count", &[("count", &count)])}</p>
                            <a class=link_class href="/gdpr/processing-register.csv">{t("gdpr-processing-download")}</a>
                        }
                        .into_any()
                    };
                    view! {
                        <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                            <h3 class="text-lg font-semibold wrap-anywhere">{t("gdpr-processing-title")}</h3>
                            <p class="text-sm text-base-content/80">{t("gdpr-processing-info")}</p>
                            {status_view}
                        </li>
                    }
                };
                let breach_card = {
                    let status_view = if s.breach_count == 0 {
                        view! {
                            <p class="text-sm text-base-content/80">{t("gdpr-breach-empty")}</p>
                            <div class="flex flex-wrap gap-2">
                                <a class=link_class href="/gdpr/breach-register.csv">{t("gdpr-breach-download")}</a>
                                <a class=link_class href="/gdpr/breach-register.pdf">{t("gdpr-breach-download-pdf")}</a>
                            </div>
                        }
                        .into_any()
                    } else if s.breach_count > breach::REGISTER_ROW_CAP {
                        view! {
                            <p class="text-sm text-base-content/80">{t("gdpr-register-too-large")}</p>
                        }
                        .into_any()
                    } else {
                        let count = s.breach_count.to_string();
                        view! {
                            <p class="text-sm font-medium">{t_with("gdpr-breach-count", &[("count", &count)])}</p>
                            <div class="flex flex-wrap gap-2">
                                <a class=link_class href="/gdpr/breach-register.csv">{t("gdpr-breach-download")}</a>
                                <a class=link_class href="/gdpr/breach-register.pdf">{t("gdpr-breach-download-pdf")}</a>
                            </div>
                        }
                        .into_any()
                    };
                    view! {
                        <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                            <h3 class="text-lg font-semibold wrap-anywhere">{t("gdpr-breach-title")}</h3>
                            <p class="text-sm text-base-content/80">{t("gdpr-breach-info")}</p>
                            {status_view}
                        </li>
                    }
                };
                let dpia_card = {
                    let status_view = if s.dpia_count == 0 {
                        view! {
                            <p class="text-sm text-base-content/80">{t("gdpr-dpia-empty")}</p>
                            <a class=link_class href="/gdpr/dpia-register.csv">{t("gdpr-dpia-download")}</a>
                        }
                        .into_any()
                    } else if s.dpia_count > dpia::REGISTER_ROW_CAP {
                        view! {
                            <p class="text-sm text-base-content/80">{t("gdpr-register-too-large")}</p>
                        }
                        .into_any()
                    } else {
                        let count = s.dpia_count.to_string();
                        view! {
                            <p class="text-sm font-medium">{t_with("gdpr-dpia-count", &[("count", &count)])}</p>
                            <a class=link_class href="/gdpr/dpia-register.csv">{t("gdpr-dpia-download")}</a>
                        }
                        .into_any()
                    };
                    view! {
                        <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                            <h3 class="text-lg font-semibold wrap-anywhere">{t("gdpr-dpia-title")}</h3>
                            <p class="text-sm text-base-content/80">{t("gdpr-dpia-info")}</p>
                            {status_view}
                        </li>
                    }
                };
                let retention_summary = if s.retention_count == 0 {
                    view! {
                        <p class="text-sm text-base-content/80">{t("gdpr-retention-empty-summary")}</p>
                    }
                    .into_any()
                } else {
                    let count = s.retention_count.to_string();
                    let in_force = s.retention_in_force.to_string();
                    view! {
                        <p class="text-sm font-medium">{t_with("gdpr-retention-count", &[("count", &count), ("in_force", &in_force)])}</p>
                    }
                    .into_any()
                };
                view! {
                    <section class="grid min-w-0 gap-4">
                        <h2 class="text-xl font-semibold">{t("gdpr-section-registers")}</h2>
                        <ul class="grid min-w-0 gap-4">
                            {processing_card}
                            {breach_card}
                            {dpia_card}
                            <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                                <h3 class="text-lg font-semibold wrap-anywhere">{t("gdpr-retention-title")}</h3>
                                <p class="text-sm text-base-content/80">{t("gdpr-retention-info")}</p>
                                {retention_summary}
                                <a class=link_class href="/admin/gdpr/retention">{t("gdpr-retention-open")}</a>
                            </li>
                        </ul>
                    </section>
                }
            });
            let staff_section = people.map(|p| {
                let summary = if p.erasable_count == 0 {
                    view! {
                        <p class="text-sm text-base-content/80">{t("gdpr-erasure-empty")}</p>
                    }
                    .into_any()
                } else {
                    let count = p.erasable_count.to_string();
                    let held_line = (p.held_count > 0).then(|| {
                        let held = p.held_count.to_string();
                        view! {
                            <p class="text-sm text-base-content/80">{t_with("gdpr-erasure-held-count", &[("count", &held)])}</p>
                        }
                    });
                    view! {
                        <p class="text-sm font-medium">{t_with("gdpr-erasure-count", &[("count", &count)])}</p>
                        {held_line}
                    }
                    .into_any()
                };
                view! {
                    <section class="grid min-w-0 gap-4">
                        <h2 class="text-xl font-semibold">{t("gdpr-section-staff")}</h2>
                        <div class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                            <h3 class="text-lg font-semibold wrap-anywhere">{t("gdpr-erasure-title")}</h3>
                            <p class="text-sm text-base-content/80">{t("gdpr-erasure-info")}</p>
                            {summary}
                            <a class=link_class href="/admin/people">{t("gdpr-erasure-open")}</a>
                        </div>
                    </section>
                }
            });
            let consent_summary = if consent_total == 0 {
                view! {
                    <p class="text-sm text-base-content/80">{t("gdpr-consent-empty")}</p>
                }
                .into_any()
            } else {
                let active_str = consent_active.to_string();
                let total_str = consent_total.to_string();
                view! {
                    <p class="text-sm font-medium">{t_with("gdpr-consent-count", &[("active", &active_str), ("total", &total_str)])}</p>
                }
                .into_any()
            };
            view! {
                <p class="text-base-content/80">{t("gdpr-tools-info")}</p>
                {registers_section}
                {staff_section}
                <section class="grid min-w-0 gap-4">
                    <h2 class="text-xl font-semibold">{t("gdpr-section-self")}</h2>
                    <div class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                        <h3 class="text-lg font-semibold wrap-anywhere">{t("consent-title")}</h3>
                        <p class="text-sm text-base-content/80">{t("gdpr-consent-card-info")}</p>
                        {consent_summary}
                        <a class=link_class href="/gdpr/consent">{t("gdpr-consent-open")}</a>
                    </div>
                </section>
            }
            .into_any()
        },
        Page::GdprRetention { rules } => {
            let list_view = if rules.is_empty() {
                shell::empty_state(
                    t("gdpr-retention-empty-title"),
                    t("gdpr-retention-empty-text"),
                )
                .into_any()
            } else {
                let cards = rules
                    .iter()
                    .map(|rule| {
                        let type_label = retention_type_label(kit, rule.data_type);
                        let badge_key = if rule.in_force {
                            "gdpr-retention-in-force"
                        } else {
                            "gdpr-retention-not-in-force"
                        };
                        let days_str = rule.retention_days.to_string();
                        let days_text = t_with("gdpr-retention-days-value", &[("days", &days_str)]);
                        let updated_text = date(&rule.updated_at).to_owned();
                        let suggested = rule.data_type.suggested_days().map(|days| {
                            let days = days.to_string();
                            t_with("gdpr-retention-suggested", &[("days", &days)])
                        });
                        view! {
                            <li class="rounded-box border border-base-300 bg-base-100 p-4 grid min-w-0 gap-3">
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <h2 class="text-lg font-semibold wrap-anywhere">{type_label}</h2>
                                    <span class="badge badge-outline">{t(badge_key)}</span>
                                </div>
                                <dl class="grid min-w-0 gap-1 text-sm text-base-content/80">
                                    <div class="flex flex-wrap gap-x-2">
                                        <dt class="font-semibold">{t("gdpr-retention-days-label")}</dt>
                                        <dd>{days_text}</dd>
                                    </div>
                                    <div class="flex flex-wrap gap-x-2">
                                        <dt class="font-semibold">{t("gdpr-retention-updated-label")}</dt>
                                        <dd>{updated_text}</dd>
                                    </div>
                                </dl>
                                {suggested.map(|text| view! {
                                    <p class="text-sm text-base-content/70">{text}</p>
                                })}
                                <form method="post" action="/admin/gdpr/retention" class="grid gap-3">
                                    <input type="hidden" name="data_type" value=rule.data_type.as_str()/>
                                    <label>{t("retention-enter-days")}<input class="input w-full" type="number" name="retention_days" min="1" max="36500" required/></label>
                                    <label>{t("retention-state")}<select class="select w-full" name="in_force" required>
                                        <option value="">{t("retention-choose")}</option>
                                        <option value="true">{t("gdpr-retention-in-force")}</option>
                                        <option value="false">{t("gdpr-retention-not-in-force")}</option>
                                    </select></label>
                                    <label>{t("retention-reason")}<input class="input w-full" name="justification" minlength="3" maxlength="500" required/></label>
                                    <button class="btn btn-primary" type="submit">{t("retention-save")}</button>
                                </form>
                            </li>
                        }
                    })
                    .collect_view();
                view! { <ul class="grid min-w-0 gap-3">{cards}</ul> }.into_any()
            };
            view! {
                <p class="text-base-content/80">{t("gdpr-retention-page-info")}</p>
                {list_view}
                <a class="link link-primary inline-flex min-h-11 items-center justify-self-start focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary" href="/admin/gdpr">{t("gdpr-back-to-tools")}</a>
            }
            .into_any()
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
        Page::PluginScreen(plugin_id, screen)=>{
            let cell=|cell:&backbone_core::screens::Cell|match cell{
                backbone_core::screens::Cell::Label(key)=>t(key),
                backbone_core::screens::Cell::Text(text)=>text.clone(),
                backbone_core::screens::Cell::Link{text,..}|backbone_core::screens::Cell::LinkTo{text,..}=>text.clone(),
            };
            let safe_path=|to:&str|to.chars().all(|c|c.is_ascii_alphanumeric()||matches!(c,'-'|'/'|'_'))&&!to.contains("//");
            let cell_view=|value:&backbone_core::screens::Cell|match value{
                backbone_core::screens::Cell::Link{text,to} if safe_path(to)=>view!{<a class="link link-primary" href=format!("/app/{plugin_id}/{to}")>{text.clone()}</a>}.into_any(),
                backbone_core::screens::Cell::LinkTo{text,plugin,to} if safe_path(to)&&safe_path(plugin)=>view!{<a class="link link-primary" href=format!("/app/{plugin}/{to}")>{text.clone()}</a>}.into_any(),
                other=>view!{{cell(other)}}.into_any(),
            };
            let blocks=screen.blocks.iter().map(|block|match block{
                backbone_core::screens::Block::Heading(key)=>view!{<h2 class="text-lg font-semibold">{t(key)}</h2>}.into_any(),
                backbone_core::screens::Block::Text(key)=>view!{<p class="text-base-content/80">{t(key)}</p>}.into_any(),
                backbone_core::screens::Block::Section(heading)=>view!{<h2 class="text-lg font-semibold">{cell_view(heading)}</h2>}.into_any(),
                backbone_core::screens::Block::Link{label,to}=>{
                    let safe=to.chars().all(|c|c.is_ascii_alphanumeric()||matches!(c,'-'|'/'|'_'));
                    if safe&&!to.contains("//"){
                        view!{<a class="btn btn-sm border-base-300 bg-base-100" href=format!("/app/{plugin_id}/{to}")>{t(label)}</a>}.into_any()
                    }else{
                        ().into_any()
                    }
                },
                backbone_core::screens::Block::Table{head,rows,empty}=>{
                    if rows.is_empty(){
                        shell::empty_state(t(empty),String::new()).into_any()
                    }else{
                        let items=rows.iter().map(|row|{
                            // The first column names the record, so it leads the card.
                            let fields=head.iter().zip(row).filter(|(_,value)|!matches!(value,backbone_core::screens::Cell::Text(text) if text.is_empty())).map(|(label,value)|view!{
                                <div class="group/field flex flex-wrap items-baseline gap-x-2 first:mb-1 first:grid">
                                    <dt class="text-sm text-base-content/80">{t(label)}</dt>
                                    <dd class="min-w-0 wrap-anywhere group-first/field:text-lg group-first/field:font-semibold">{cell_view(value)}</dd>
                                </div>
                            }).collect_view();
                            view!{<li class="card-motion rounded-box border border-base-300 bg-base-100 p-4"><dl class="grid min-w-0 gap-1">{fields}</dl></li>}
                        }).collect_view();
                        view!{<ul class="grid gap-3 grid-cols-[repeat(auto-fill,minmax(min(100%,15rem),1fr))]" data-wide="">{items}</ul>}.into_any()
                    }
                },
                backbone_core::screens::Block::Value{label,value}=>view!{
                    <div class="grid gap-1"><span class="font-semibold">{t(label)}</span>
                        <code class="rounded-box bg-base-200 p-2 break-all select-all">{value.clone()}</code></div>
                }.into_any(),
                backbone_core::screens::Block::Form{action,back,fields,submit}=>{
                    use backbone_core::screens::FieldKind;
                    let post=format!("/app/{plugin_id}/do/{action}");
                    let controls=fields.iter().map(|field|{
                        let name=field.name;
                        let help=field.help.map(|key|view!{<span class="text-sm text-base-content/70">{t(key)}</span>});
                        match &field.kind{
                            FieldKind::Hidden(value)=>view!{<input type="hidden" name=name value=value.clone()/>}.into_any(),
                            FieldKind::Text(value)=>view!{
                                <label class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>
                                    <input class="input input-bordered w-full" type="text" name=name value=value.clone() maxlength="120"/>{help}</label>
                            }.into_any(),
                            FieldKind::Paste(value)=>view!{
                                <label class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>
                                    <textarea class="textarea textarea-bordered w-full font-mono" rows="8" name=name>{value.clone()}</textarea>{help}</label>
                            }.into_any(),
                            FieldKind::Date(value)=>view!{
                                <label class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>
                                    <input class="input input-bordered w-full" type="date" name=name value=value.clone()/>{help}</label>
                            }.into_any(),
                            FieldKind::Secret=>view!{
                                <label class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>
                                    <input class="input input-bordered w-full" type="password" name=name value="" maxlength="120" autocomplete="off"/>{help}</label>
                            }.into_any(),
                            FieldKind::Check(checked)=>view!{
                                <label class="flex items-start gap-2"><input class="checkbox mt-1" type="checkbox" name=name value="on" checked=*checked/>
                                    <span class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>{help}</span></label>
                            }.into_any(),
                            FieldKind::Area(value)=>view!{
                                <label class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>
                                    <textarea class="textarea textarea-bordered w-full" name=name rows="4" maxlength="2000">{value.clone()}</textarea>{help}</label>
                            }.into_any(),
                            FieldKind::Many{values,options}=>{
                                let items=options.iter().map(|(option,shown)|view!{
                                    <label class="flex items-center gap-2"><input class="checkbox" type="checkbox" name=name value=option.clone() checked=values.contains(option)/><span>{cell(shown)}</span></label>
                                }).collect_view();
                                view!{
                                    <fieldset class="grid gap-1"><legend class="font-semibold">{t(field.label)}</legend>{items}{help}</fieldset>
                                }.into_any()
                            },
                            FieldKind::Choice{value,options}=>{
                                let items=options.iter().map(|(option,shown)|view!{
                                    <option value=option.clone() selected=option==value>{cell(shown)}</option>
                                }).collect_view();
                                view!{
                                    <label class="grid gap-1"><span class="font-semibold">{t(field.label)}</span>
                                        <select class="select select-bordered w-full" name=name>{items}</select>{help}</label>
                                }.into_any()
                            },
                        }
                    }).collect_view();
                    view!{
                        <form method="post" action=post class="grid max-w-3xl gap-3">
                            <input type="hidden" name="back" value=back.clone()/>
                            {controls}
                            <button class="btn btn-primary w-fit" type="submit">{t(submit)}</button>
                        </form>
                    }.into_any()
                },
                backbone_core::screens::Block::Files{field,item,back,items,empty}=>{
                    let list=if items.is_empty(){
                        shell::empty_state(t(empty),String::new()).into_any()
                    }else{
                        let rows=items.iter().filter(|file|safe_path(&file.to)).map(|file|view!{
                            <li class="flex flex-wrap items-baseline gap-x-3 rounded-box border border-base-300 bg-base-100 p-3">
                                <a class="link link-primary min-w-0 wrap-anywhere" href=format!("/app/{plugin_id}/{}",file.to)>{file.name.clone()}</a>
                                <span class="text-sm text-base-content/70">{file.size.clone()}</span>
                            </li>
                        }).collect_view();
                        view!{<ul class="grid gap-2">{rows}</ul>}.into_any()
                    };
                    let action=format!("/app/{plugin_id}/upload");
                    view!{
                        {list}
                        <form method="post" action=action enctype="multipart/form-data" class="grid gap-2">
                            <input type="hidden" name=*field value=item.clone()/>
                            <input type="hidden" name="back" value=back.clone()/>
                            <label class="grid gap-1">
                                <span class="font-semibold">{t("projects-files-add")}</span>
                                <input class="file-input" type="file" name="file" required accept=".pdf,.png,.jpg,.jpeg,application/pdf,image/png,image/jpeg"/>
                            </label>
                            <p class="text-sm text-base-content/70">{t("projects-files-hint")}</p>
                            <button class="btn btn-primary w-fit" type="submit">{t("projects-files-upload")}</button>
                        </form>
                    }.into_any()
                },
                backbone_core::screens::Block::Board{action,id_field,column_field,columns}=>{
                    let post=format!("/app/{plugin_id}/do/{action}");
                    let targets:Vec<(&'static str,&'static str)>=columns.iter().map(|column|(column.key,column.label)).collect();
                    let lanes=columns.iter().map(|column|{
                        let cards=column.cards.iter().map(|card|{
                            let buttons=targets.iter().filter(|(key,_)|*key!=column.key).map(|(key,label)|view!{
                                <button class="btn btn-sm" type="submit" name=*column_field value=*key>{t(label)}</button>
                            }).collect_view();
                            view!{
                                <li class="card-motion rounded-box border border-base-300 bg-base-100 p-3 grid gap-2" draggable="true" data-card=card.id.clone()>
                                    <span class="min-w-0 wrap-anywhere">{card.title.clone()}</span>
                                    <form method="post" action=post.clone() class="flex flex-wrap items-center gap-1">
                                        <input type="hidden" name=*id_field value=card.id.clone()/>
                                        <input type="hidden" name="back" value="board"/>
                                        <span class="text-xs">{t("projects-board-move-to")}</span>
                                        {buttons}
                                    </form>
                                </li>
                            }
                        }).collect_view();
                        view!{
                            <section class="rounded-box bg-base-200 p-3 grid content-start gap-2" data-column=column.key>
                                <h2 class="text-lg font-semibold">{t(column.label)}</h2>
                                <ul class="grid gap-2 min-h-12" data-cards="">{cards}</ul>
                            </section>
                        }
                    }).collect_view();
                    view!{
                        <div class="grid gap-3 grid-cols-[repeat(auto-fit,minmax(min(100%,14rem),1fr))]" data-wide="" data-board="" data-post=post.clone() data-id-field=*id_field data-column-field=*column_field data-error=t("projects-board-move-failed")>
                            {lanes}
                        </div>
                        <p role="status" class="text-error" data-board-status=""></p>
                        <script src="/assets/board.js" defer></script>
                    }.into_any()
                },
            }).collect_view();
            // Links sit side by side; every other block takes a full row.
            view!{<div class="flex flex-wrap items-center gap-x-2 gap-y-4 [&>:not(a)]:w-full [&>:not(a)]:min-w-0">{blocks}</div>}.into_any()
        },
        Page::Menu=>{
            let menu=shell::menu(kit,enabled.as_deref().unwrap_or_default(),&theme.rights);
            view!{
                {theme.rights.owner.then(||view!{<div class="md:hidden">{shell::simple_switch(kit,theme.simple)}</div>})}
                {if theme.simple{shell::simple_home(enabled.as_deref().unwrap_or_default(),kit).into_any()}else{shell::menu_list(&menu,&active,kit).into_any()}}
            }.into_any()
        },
        Page::Error(key) => {
            let (back_href, back_label) = if enabled.is_some() {
                ("/menu", t("back-to-menu"))
            } else {
                ("/sign-in", t("sign-in"))
            };
            view! {
                {shell::error_state(t("unavailable"), t(key))}
                <a class="link link-primary" href=back_href>{back_label}</a>
            }
            .into_any()
        }
    };
    let menu = enabled
        .as_deref()
        .map(|ids| shell::menu(kit, ids, &theme.rights));
    let body = match menu {
        Some(menu) => shell::frame(
            kit,
            (&brand, has_logo),
            &menu,
            &active,
            theme,
            title.clone(),
            content,
        )
        .into_any(),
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
        <html lang="en-GB" data-theme=theme.theme.map(shell::Theme::as_str)>
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"/>
                <title>{format!("{title} · {brand}")}</title>
                <link rel="stylesheet" href="/assets/app.css"/>
                <link rel="stylesheet" href="/assets/theme.css"/>
            </head>
            <body class="min-h-screen bg-base-200 text-base-content">{body}</body>
        </html>
    }
}

async fn render_document(
    kit: Arc<Kit>,
    overrides: BrandOverride,
    theme: shell::Look,
    page: Page,
) -> Response {
    // Direct handlers bypass the executor setup in Leptos route registration.
    let _ = any_spawner::Executor::init_tokio();
    let rendered =
        leptos_axum::render_app_async(move || document(&kit, &overrides, theme, page.clone()))(
            Request::new(Body::empty()),
        )
        .await;
    without_inline_scripts(rendered).await
}

/// The renderer puts small inline scripts at the end of a page for resources and hydration. These
/// pages use neither, and the content security policy refuses inline scripts, so the browser
/// would only log an error for each. The only scripts left are the ones loaded from this site.
async fn without_inline_scripts(response: Response) -> Response {
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 8 * 1024 * 1024).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let html = String::from_utf8_lossy(&bytes);
    let mut cleaned = String::with_capacity(html.len());
    let mut rest: &str = &html;
    while let Some(start) = rest.find("<script nonce=") {
        let Some(end) = rest[start..].find("</script>") else {
            break;
        };
        cleaned.push_str(&rest[..start]);
        rest = &rest[start + end + "</script>".len()..];
    }
    cleaned.push_str(rest);
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(cleaned))
}

async fn render_themed(
    auth: Arc<Auth>,
    session_hash: Option<&[u8; 32]>,
    theme: shell::Look,
    page: Page,
    status: StatusCode,
) -> Response {
    let is_error_page = matches!(&page, Page::Error(_));
    let mut theme = theme;
    if let (Page::Signed(..), Some(hash)) = (&page, session_hash) {
        theme.rights = sessions::admin_rights(&auth.pool, hash).await;
    }
    theme.simple &= theme.rights.owner;
    let kit = if theme.simple {
        auth.simple_kit.clone()
    } else {
        auth.kit.clone()
    };
    // Only a page with a board loads the one script (served from this origin) that adds drag
    // and drop; every other page keeps the strict policy.
    let has_board = matches!(&page, Page::Signed(_, inner) if matches!(&**inner,
        Page::PluginScreen(_, screen) if screen.blocks.iter().any(|block|
            matches!(block, backbone_core::screens::Block::Board { .. }))));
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
    let mut response = render_document(kit, overrides, theme, page).await;
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static(if has_board{
        "default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'self'; img-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
    }else{
        "default-src 'none'; style-src 'self'; img-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
    }));
    response
}

async fn render_with_session(
    auth: Arc<Auth>,
    session_hash: Option<&[u8; 32]>,
    page: Page,
    status: StatusCode,
) -> Response {
    render_themed(auth, session_hash, shell::Look::default(), page, status).await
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
        Ok((response, destination)) => redirect_if_html(&headers, response, destination),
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
    theme: shell::Look,
    page: Page,
    status: StatusCode,
) -> Response {
    match session_menu(&auth, hash).await {
        Ok(enabled) => {
            render_themed(
                auth,
                Some(hash),
                theme,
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
    signed_render(
        auth,
        &hash,
        look_cookies(&headers),
        Page::Menu,
        StatusCode::OK,
    )
    .await
}

/// Landing page for an enabled plugin. Disabled, unknown or forbidden plugins get a plain
/// refusal, decided by the same server check as `/api/plugins/{id}`.
pub(super) async fn plugin_home(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    plugin_screen(auth, headers, id, "").await
}

/// A sub-page of an enabled plugin, such as `/app/projects/tasks`.
pub(super) async fn plugin_page(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path((id, page)): Path<(String, String)>,
) -> Response {
    plugin_screen(auth, headers, id, &page).await
}

async fn plugin_screen(auth: Arc<Auth>, headers: HeaderMap, id: String, page: &str) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let theme = look_cookies(&headers);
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
    let result = match (result, known.and_then(backbone_core::screens::lookup)) {
        (Ok(key), Some(build)) => build(&ctx, page)
            .await
            .map(|screen| Page::PluginScreen(key, screen)),
        (Ok(key), None) if page.is_empty() => Ok(Page::Plugin(key)),
        (Ok(_), None) => Err(ActionError::NotFound),
        (Err(error), _) => Err(error),
    };
    match result {
        Ok(page) => {
            let page = Page::Signed(enabled, Box::new(page));
            render_themed(auth, Some(&hash), theme, page, StatusCode::OK).await
        }
        Err(error) => {
            let status = if error == ActionError::NotFound {
                StatusCode::NOT_FOUND
            } else {
                plugin_failure(error)
            };
            let key = if status == StatusCode::NOT_FOUND {
                "page-missing"
            } else if status == StatusCode::SERVICE_UNAVAILABLE {
                "settings-retry"
            } else {
                "access-denied"
            };
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error(key))),
                status,
            )
            .await
        }
    }
}

/// A page of a plugin, as a redirect target: letters, digits, `-`, `_` and `/` only, no `//`.
fn is_safe_page(value: &str) -> bool {
    !value.is_empty()
        && !value.contains("//")
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '/' | '_'))
}

/// `POST /app/{id}/do/{action}`: a form posted by a plugin screen, such as a board move.
/// Same-origin and session are checked here, the plugin switch by `plugins::route`, and the
/// plugin's own action decides everything else. A script asks for JSON and gets the new
/// column; a plain form gets a redirect back to the page it came from.
pub(super) async fn plugin_do(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Response {
    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if same_origin(&headers, &auth.origin).is_err() {
        return plugin_do_refusal(auth, wants_json, StatusCode::FORBIDDEN).await;
    }
    let Ok(hash) = session_hash(&headers) else {
        return plugin_do_refusal(auth, wants_json, StatusCode::UNAUTHORIZED).await;
    };
    let Ok(Form(mut fields)) = form else {
        return plugin_refusal(auth, Some(&hash), wants_json, StatusCode::BAD_REQUEST).await;
    };
    // `back` only says which page of this plugin to return to; the plugin never sees it.
    let back = fields
        .iter()
        .find(|(key, _)| key == "back")
        .map(|(_, value)| value.clone())
        .filter(|value| is_safe_page(value))
        .unwrap_or_default();
    fields.retain(|(key, _)| key != "back");
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let known = backbone_core::plugin::registry()
        .ok()
        .and_then(|all| all.get_key_value(&id))
        .map(|(key, _)| key.as_str());
    let result = match (
        known,
        known.and_then(backbone_core::screens::lookup_actions),
    ) {
        (Some(key), Some(act)) => match plugins::route(&ctx, key).await {
            Ok(()) => act(&ctx, &action, &fields)
                .await
                .map(|column| (key, column)),
            Err(error) => Err(error),
        },
        _ => Err(ActionError::NotFound),
    };
    match result {
        Ok((_, column)) if wants_json => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            serde_json::json!({ "column": column }).to_string(),
        )
            .into_response(),
        Ok((key, column)) => (
            StatusCode::SEE_OTHER,
            [
                (
                    header::LOCATION,
                    // A plugin can send the person to a page of its own after a post, with
                    // `to:<page>`; the page is held to the same few characters as `back`.
                    match column.strip_prefix("to:").filter(|page| is_safe_page(page)) {
                        Some(page) => format!("/app/{key}/{page}"),
                        None if back.is_empty() => format!("/app/{key}"),
                        None => format!("/app/{key}/{back}"),
                    },
                ),
                (header::CACHE_CONTROL, "no-store".to_owned()),
            ],
        )
            .into_response(),
        Err(error) => {
            // The plugin's own plain reason, if it gave one.
            let reason = match &error {
                ActionError::Refused(key) => Some(*key),
                _ => None,
            };
            let status = match error {
                ActionError::NotFound => StatusCode::NOT_FOUND,
                // Something this form clashes with, such as a name already in use.
                ActionError::Conflict => StatusCode::CONFLICT,
                other => plugin_failure(other),
            };
            plugin_refusal_with(auth, Some(&hash), wants_json, status, reason).await
        }
    }
}

/// Upload to a plugin screen: the fields first, then one `file` part, streamed into private
/// staging with the size cap and signature checks, then handed to the plugin to store. The
/// staged bytes are discarded afterwards whatever happened.
pub(super) async fn plugin_upload(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    use backbone_core::actions::files::FileStores;
    if same_origin(&headers, &auth.origin).is_err() {
        return plugin_do_refusal(auth, false, StatusCode::FORBIDDEN).await;
    }
    let Ok(hash) = session_hash(&headers) else {
        return plugin_do_refusal(auth, false, StatusCode::UNAUTHORIZED).await;
    };
    if let Err(status) = super::upload_allowed(&auth, peer, &hash) {
        return plugin_refusal(auth, Some(&hash), false, status).await;
    }
    let Ok(mut multipart) = multipart else {
        return plugin_refusal(auth, Some(&hash), false, StatusCode::BAD_REQUEST).await;
    };
    let Ok(stores) = FileStores::current() else {
        return plugin_refusal(auth, Some(&hash), false, StatusCode::SERVICE_UNAVAILABLE).await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let known = backbone_core::plugin::registry()
        .ok()
        .and_then(|all| all.get_key_value(&id))
        .map(|(key, _)| key.as_str());
    let (Some(key), Some(hooks)) = (known, known.and_then(backbone_core::screens::lookup_files))
    else {
        return plugin_refusal(auth, Some(&hash), false, StatusCode::NOT_FOUND).await;
    };
    if let Err(error) = plugins::route(&ctx, key).await {
        let status = if error == ActionError::NotFound {
            StatusCode::NOT_FOUND
        } else {
            plugin_failure(error)
        };
        return plugin_refusal(auth, Some(&hash), false, status).await;
    }

    let mut fields: Vec<(String, String)> = Vec::new();
    let mut staged = None;
    let mut name = String::new();
    let mut status = StatusCode::BAD_REQUEST;
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => {
                staged = None;
                break;
            }
        };
        let Some(field_name) = field.name().map(str::to_owned) else {
            staged = None;
            break;
        };
        if field_name != "file" {
            match read_text_field(field, 4096).await {
                Ok(text) => fields.push((field_name, text)),
                Err(_) => break,
            }
            continue;
        }
        if staged.is_some() {
            // One file per request.
            staged = None;
            break;
        }
        name = field.file_name().unwrap_or_default().to_owned();
        let Ok(mut writer) = stores.staging.begin_staging(
            backbone_core::upload::MAX_UPLOAD_BYTES,
            backbone_core::upload::DeclaredType::default(),
        ) else {
            status = StatusCode::SERVICE_UNAVAILABLE;
            break;
        };
        let mut failed = None;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    if let Err(error) = writer.push(&chunk) {
                        failed = Some(error);
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    failed = Some(if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                        backbone_core::upload::UploadError::TooLarge
                    } else {
                        backbone_core::upload::UploadError::Io(std::io::ErrorKind::UnexpectedEof)
                    });
                    break;
                }
            }
        }
        if let Some(error) = failed {
            status = match error {
                backbone_core::upload::UploadError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
                backbone_core::upload::UploadError::UnsupportedType
                | backbone_core::upload::UploadError::InvalidSignature
                | backbone_core::upload::UploadError::TypeMismatch => {
                    StatusCode::UNSUPPORTED_MEDIA_TYPE
                }
                _ => StatusCode::BAD_REQUEST,
            };
            break;
        }
        match writer.finish() {
            Ok(done) => staged = Some(done),
            Err(
                backbone_core::upload::UploadError::UnsupportedType
                | backbone_core::upload::UploadError::InvalidSignature,
            ) => {
                status = StatusCode::UNSUPPORTED_MEDIA_TYPE;
                break;
            }
            Err(_) => break,
        }
    }
    let back: String = fields
        .iter()
        .find(|(key, _)| key == "back")
        .map(|(_, value)| value.clone())
        .filter(|value| {
            !value.is_empty()
                && !value.contains("//")
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '/' | '_'))
        })
        .unwrap_or_default();
    fields.retain(|(key, _)| key != "back");
    let Some(staged) = staged else {
        return plugin_refusal(auth, Some(&hash), false, status).await;
    };
    let pending = backbone_core::screens::PendingUpload {
        name,
        staging_key: staged.key.clone(),
        size_bytes: i64::try_from(staged.byte_count).unwrap_or(i64::MAX),
    };
    let result = (hooks.upload)(&ctx, &fields, pending).await;
    backbone_core::actions::files::discard_staged(&staged.key);
    match result {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [
                (
                    header::LOCATION,
                    if back.is_empty() {
                        format!("/app/{key}")
                    } else {
                        format!("/app/{key}/{back}")
                    },
                ),
                (header::CACHE_CONTROL, "no-store".to_owned()),
            ],
        )
            .into_response(),
        Err(error) => {
            let status = match error {
                ActionError::NotFound => StatusCode::NOT_FOUND,
                ActionError::Conflict => StatusCode::CONFLICT,
                // The plugin's way of saying the file did not pass its safety check.
                ActionError::Held => StatusCode::UNPROCESSABLE_ENTITY,
                other => plugin_failure(other),
            };
            plugin_refusal(auth, Some(&hash), false, status).await
        }
    }
}

/// `Content-Disposition` for a download: always an attachment, with a generated ASCII name and
/// the person's own name as an RFC 5987 `filename*` that is percent-encoded byte by byte.
fn attachment_disposition(name: &str, content_type: &str) -> String {
    let extension = match content_type {
        "application/pdf" => "pdf",
        "text/csv" => "csv",
        "image/png" => "png",
        _ => "jpg",
    };
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"attachment.{extension}\"; filename*=UTF-8''{encoded}")
}

/// Download from a plugin: the plugin decides who may and opens the bytes; this only adds the
/// headers that keep a browser from running or caching them.
pub(super) async fn plugin_download(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path((id, item)): Path<(String, String)>,
) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return plugin_do_refusal(auth, false, StatusCode::UNAUTHORIZED).await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let known = backbone_core::plugin::registry()
        .ok()
        .and_then(|all| all.get_key_value(&id))
        .map(|(key, _)| key.as_str());
    let (Some(key), Some(hooks)) = (known, known.and_then(backbone_core::screens::lookup_files))
    else {
        return plugin_refusal(auth, Some(&hash), false, StatusCode::NOT_FOUND).await;
    };
    let opened = match plugins::route(&ctx, key).await {
        Ok(()) => (hooks.download)(&ctx, &item).await,
        Err(error) => Err(error),
    };
    match opened {
        Ok(file) => {
            let disposition = attachment_disposition(&file.name, file.content_type);
            let body = Body::from_stream(tokio_util::io::ReaderStream::new(
                tokio::fs::File::from_std(file.file),
            ));
            let mut response = Response::new(body);
            let h = response.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(file.content_type),
            );
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(file.size_bytes));
            if let Ok(value) = HeaderValue::from_str(&disposition) {
                h.insert(header::CONTENT_DISPOSITION, value);
            }
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            h.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; sandbox"),
            );
            response
        }
        Err(error) => {
            let status = if error == ActionError::NotFound {
                StatusCode::NOT_FOUND
            } else {
                plugin_failure(error)
            };
            plugin_refusal(auth, Some(&hash), false, status).await
        }
    }
}

async fn plugin_do_refusal(auth: Arc<Auth>, wants_json: bool, status: StatusCode) -> Response {
    plugin_refusal(auth, None, wants_json, status).await
}

/// A refused plugin request. With the person's session the error page is the signed-in one,
/// whose link goes back to the menu rather than to sign-in.
async fn plugin_refusal(
    auth: Arc<Auth>,
    session: Option<&[u8; 32]>,
    wants_json: bool,
    status: StatusCode,
) -> Response {
    plugin_refusal_with(auth, session, wants_json, status, None).await
}

/// [`plugin_refusal`] with the plugin's own reason (a label key) when it gave one.
async fn plugin_refusal_with(
    auth: Arc<Auth>,
    session: Option<&[u8; 32]>,
    wants_json: bool,
    status: StatusCode,
    reason: Option<&'static str>,
) -> Response {
    if wants_json {
        return (status, [(header::CACHE_CONTROL, "no-store")]).into_response();
    }
    let key = reason.unwrap_or(match status {
        StatusCode::NOT_FOUND => "page-missing",
        StatusCode::SERVICE_UNAVAILABLE => "settings-retry",
        StatusCode::UNAUTHORIZED => "session-expired",
        StatusCode::BAD_REQUEST => "request-invalid",
        StatusCode::CONFLICT => "request-conflict",
        StatusCode::PAYLOAD_TOO_LARGE => "upload-too-large",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "upload-wrong-type",
        StatusCode::UNPROCESSABLE_ENTITY => "upload-blocked",
        StatusCode::TOO_MANY_REQUESTS => "upload-limited",
        _ => "access-denied",
    });
    match session {
        Some(hash) if status != StatusCode::UNAUTHORIZED => {
            signed_render(auth, hash, shell::Look::default(), Page::Error(key), status).await
        }
        _ => render(auth, Page::Error(key), status).await,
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
    let theme = look_cookies(&headers);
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
        Ok(data) => {
            signed_render(
                auth,
                &hash,
                theme,
                Page::Region(data, saved),
                StatusCode::OK,
            )
            .await
        }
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
    let theme = look_cookies(&headers);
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
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Brand(form, None))),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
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
    let theme = look_cookies(&headers);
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
            return render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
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
        return render_themed(
            auth,
            Some(&hash),
            theme,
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
            return render_themed(
                auth,
                Some(&hash),
                theme,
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
        return render_themed(
            auth,
            Some(&hash),
            theme,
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
                render_themed(
                    auth,
                    Some(&hash),
                    theme,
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
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(
                    enabled,
                    Box::new(Page::Brand(form, Some(("brand-invalid", true)))),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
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

struct PeopleContext {
    hash: [u8; 32],
    theme: shell::Look,
    enabled: Vec<&'static str>,
    actor: Uuid,
    rows: Vec<PersonRow>,
}

async fn people_context(auth: &Arc<Auth>, headers: &HeaderMap) -> Result<PeopleContext, Response> {
    let Ok(hash) = session_hash(headers) else {
        return Err(render(
            auth.clone(),
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await);
    };
    let theme = look_cookies(headers);
    let enabled = match session_menu(auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return Err(refusal),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match people::list_for_admin(&ctx).await {
        Ok((actor, rows)) => Ok(PeopleContext {
            hash,
            theme,
            enabled,
            actor,
            rows,
        }),
        Err(ActionError::Denied) => Err(render_themed(
            auth.clone(),
            Some(&hash),
            theme,
            Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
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
    state: PeopleContext,
    invite: InviteForm,
    notice: Option<(&'static str, bool)>,
    status: StatusCode,
) -> Response {
    render_themed(
        auth,
        Some(&state.hash),
        state.theme,
        Page::Signed(
            state.enabled,
            Box::new(Page::People {
                actor: state.actor,
                rows: state.rows,
                invite,
                notice,
            }),
        ),
        status,
    )
    .await
}

async fn refresh_people(
    auth: Arc<Auth>,
    mut state: PeopleContext,
    notice: (&'static str, bool),
    status: StatusCode,
) -> Response {
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match people::list_for_admin(&ctx).await {
        Ok((actor, rows)) => {
            state.actor = actor;
            state.rows = rows;
            render_people(auth, state, InviteForm::default(), Some(notice), status).await
        }
        Err(ActionError::Denied) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("people-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn people(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let state = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    render_people(auth, state, InviteForm::default(), None, StatusCode::OK).await
}

pub(super) async fn invite_person(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<InviteInput>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(input)) = form else {
        return render_people(
            auth,
            state,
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
        session_hash: &state.hash,
    };
    match actions::run::<people::Invite>(&ctx, input).await {
        Ok(_) => refresh_people(auth, state, ("people-invited-ok", false), StatusCode::OK).await,
        Err(ActionError::Invalid) => {
            render_people(
                auth,
                state,
                preserved,
                Some(("people-invite-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Conflict) => {
            render_people(
                auth,
                state,
                preserved,
                Some(("people-invite-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("people-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn resend_invitation(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(target) = id.parse::<Uuid>() else {
        return render_people(
            auth,
            state,
            InviteForm::default(),
            Some(("people-resend-conflict", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match invitation::resend(&ctx, target).await {
        Ok(()) => refresh_people(auth, state, ("people-resent-ok", false), StatusCode::OK).await,
        Err(ActionError::Conflict | ActionError::NotFound | ActionError::Invalid) => {
            render_people(
                auth,
                state,
                InviteForm::default(),
                Some(("people-resend-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("access-denied"),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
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
    let state = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(target) = id.parse::<Uuid>() else {
        return render_people(
            auth,
            state,
            InviteForm::default(),
            Some(("people-deactivate-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(Form(form)) = form else {
        return render_people(
            auth,
            state,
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
            state,
            InviteForm::default(),
            Some(("people-confirm-required", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match actions::run::<actions::Deactivate>(&ctx, target).await {
        Ok(()) => {
            refresh_people(
                auth,
                state,
                ("people-deactivated-ok", false),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_people(
                auth,
                state,
                InviteForm::default(),
                Some(("people-deactivate-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Denied) => {
            refresh_people(
                auth,
                state,
                ("people-deactivate-denied", true),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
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
    let state = match people_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(target) = id.parse::<Uuid>() else {
        return render_people(
            auth,
            state,
            InviteForm::default(),
            Some(("people-erase-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let allowed =
        auth.erasures.lock().map_err(|_| ()).map(|mut attempts| {
            attempts.allow(Instant::now(), peer.ip(), &hex::encode(state.hash))
        });
    match allowed {
        Ok(true) => {}
        Ok(false) => {
            return render_people(
                auth,
                state,
                InviteForm::default(),
                Some(("people-erase-limited", true)),
                StatusCode::TOO_MANY_REQUESTS,
            )
            .await;
        }
        Err(_) => {
            return render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("people-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }
    }
    let Ok(Form(form)) = form else {
        return render_people(
            auth,
            state,
            InviteForm::default(),
            Some(("people-erase-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match actions::erase::erase(
        &ctx,
        &auth.key,
        EraseInput::new(target, form.confirm_email, form.reason),
        form.code.trim(),
    )
    .await
    {
        Ok(()) => refresh_people(auth, state, ("people-erased-ok", false), StatusCode::OK).await,
        Err(ActionError::Denied) => {
            refresh_people(
                auth,
                state,
                ("people-erase-denied", true),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(error) => {
            let (key, status) = match error {
                ActionError::Invalid => ("people-erase-invalid", StatusCode::BAD_REQUEST),
                ActionError::Confirmation => ("people-erase-confirmation", StatusCode::BAD_REQUEST),
                ActionError::Reason => ("people-erase-reason", StatusCode::BAD_REQUEST),
                ActionError::StepUp => ("people-erase-step-up", StatusCode::BAD_REQUEST),
                ActionError::Held => ("people-erase-held", StatusCode::CONFLICT),
                ActionError::Retention(_) => ("people-erase-retention", StatusCode::CONFLICT),
                _ => {
                    return render_with_session(
                        auth,
                        Some(&state.hash),
                        Page::Error("people-retry"),
                        StatusCode::SERVICE_UNAVAILABLE,
                    )
                    .await;
                }
            };
            render_people(
                auth,
                state,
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

fn parse_activity_query(query: Option<&str>) -> Result<ActivityQuery, ()> {
    let mut parsed = ActivityQuery::default();
    let Some(raw) = query.filter(|q| !q.is_empty()) else {
        return Ok(parsed);
    };
    let mut seen_before = false;
    let mut seen_limit = false;
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(());
        };
        match key {
            "before" if !seen_before => {
                seen_before = true;
                parsed.before = Some(value.parse::<Uuid>().map_err(|_| ())?);
            }
            "limit" if !seen_limit => {
                seen_limit = true;
                parsed.limit = Some(value.parse::<usize>().map_err(|_| ())?);
            }
            _ => return Err(()),
        }
    }
    parsed.validate().map_err(|_| ())?;
    Ok(parsed)
}

pub(super) async fn activity(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let theme = look_cookies(&headers);
    let enabled = match session_menu(&auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return refusal,
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    let Ok(query) = parse_activity_query(uri.query()) else {
        return match activity::list(
            &ctx,
            ActivityQuery {
                before: None,
                limit: Some(1),
            },
        )
        .await
        {
            Err(ActionError::Denied) => {
                render_themed(
                    auth,
                    Some(&hash),
                    theme,
                    Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
                    StatusCode::FORBIDDEN,
                )
                .await
            }
            Err(ActionError::Storage) => {
                render_with_session(
                    auth,
                    Some(&hash),
                    Page::Error("activity-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await
            }
            _ => {
                render_themed(
                    auth,
                    Some(&hash),
                    theme,
                    Page::Signed(enabled, Box::new(Page::Error("activity-invalid"))),
                    StatusCode::BAD_REQUEST,
                )
                .await
            }
        };
    };
    match activity::list(&ctx, query).await {
        Ok(page) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(
                    enabled,
                    Box::new(Page::Activity {
                        page,
                        has_previous: query.before.is_some(),
                    }),
                ),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("activity-not-found"))),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("activity-invalid"))),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("activity-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn gdpr_tools(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let theme = look_cookies(&headers);
    let enabled = match session_menu(&auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return refusal,
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };

    let settings = match retention::list(&ctx).await {
        Ok(rules) => {
            let processing_count = match processing::list(&ctx).await {
                Ok(list) => list.len(),
                Err(ActionError::Denied) => {
                    return render_themed(
                        auth,
                        Some(&hash),
                        theme,
                        Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
                        StatusCode::FORBIDDEN,
                    )
                    .await;
                }
                Err(_) => {
                    return render_with_session(
                        auth,
                        Some(&hash),
                        Page::Error("gdpr-retry"),
                        StatusCode::SERVICE_UNAVAILABLE,
                    )
                    .await;
                }
            };
            let breach_count = match breach::list(&ctx).await {
                Ok(list) => list.len(),
                Err(ActionError::Denied) => {
                    return render_themed(
                        auth,
                        Some(&hash),
                        theme,
                        Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
                        StatusCode::FORBIDDEN,
                    )
                    .await;
                }
                Err(_) => {
                    return render_with_session(
                        auth,
                        Some(&hash),
                        Page::Error("gdpr-retry"),
                        StatusCode::SERVICE_UNAVAILABLE,
                    )
                    .await;
                }
            };
            let dpia_count = match dpia::list(&ctx).await {
                Ok(list) => list.len(),
                Err(ActionError::Denied) => {
                    return render_themed(
                        auth,
                        Some(&hash),
                        theme,
                        Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
                        StatusCode::FORBIDDEN,
                    )
                    .await;
                }
                Err(_) => {
                    return render_with_session(
                        auth,
                        Some(&hash),
                        Page::Error("gdpr-retry"),
                        StatusCode::SERVICE_UNAVAILABLE,
                    )
                    .await;
                }
            };
            Some(GdprSettingsTools {
                processing_count,
                breach_count,
                dpia_count,
                retention_count: rules.len(),
                retention_in_force: rules.iter().filter(|r| r.in_force).count(),
            })
        }
        Err(ActionError::Denied) => None,
        Err(_) => {
            return render_with_session(
                auth,
                Some(&hash),
                Page::Error("gdpr-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }
    };

    let people = match people::list_for_admin(&ctx).await {
        Ok((actor, rows)) => {
            let erasable_count = rows.iter().filter(|p| p.id != actor && !p.is_owner).count();
            let held_count = rows
                .iter()
                .filter(|p| p.id != actor && !p.is_owner && p.held)
                .count();
            Some(GdprPeopleTools {
                erasable_count,
                held_count,
            })
        }
        Err(ActionError::Denied) => None,
        Err(_) => {
            return render_with_session(
                auth,
                Some(&hash),
                Page::Error("gdpr-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }
    };

    if settings.is_none() && people.is_none() {
        return render_themed(
            auth,
            Some(&hash),
            theme,
            Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
            StatusCode::FORBIDDEN,
        )
        .await;
    }

    let records = match consent::list(&ctx).await {
        Ok(records) => records,
        Err(ActionError::Denied) => {
            return render(
                auth,
                Page::Login(Some("session-expired")),
                StatusCode::UNAUTHORIZED,
            )
            .await;
        }
        Err(_) => {
            return render_with_session(
                auth,
                Some(&hash),
                Page::Error("gdpr-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }
    };
    let consent_total = records.len();
    let consent_active = records.iter().filter(|r| r.withdrawn_at.is_none()).count();

    render_themed(
        auth,
        Some(&hash),
        theme,
        Page::Signed(
            enabled,
            Box::new(Page::GdprTools {
                settings,
                people,
                consent_active,
                consent_total,
            }),
        ),
        StatusCode::OK,
    )
    .await
}

pub(super) async fn save_retention(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<retention::RetentionInput>, FormRejection>,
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
    let Ok(Form(input)) = form else {
        return render(
            auth,
            Page::Error("retention-invalid"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match retention::save(&ctx, input).await {
        Ok(()) => axum::response::Redirect::to("/admin/gdpr/retention").into_response(),
        Err(ActionError::Denied) => {
            render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await
        }
        Err(ActionError::Invalid) => {
            render(
                auth,
                Page::Error("retention-invalid"),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(_) => {
            render(
                auth,
                Page::Error("retention-retry"),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
            .await
        }
    }
}

pub(super) async fn gdpr_retention(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let Ok(hash) = session_hash(&headers) else {
        return render(
            auth,
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    };
    let theme = look_cookies(&headers);
    let enabled = match session_menu(&auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return refusal,
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match retention::list(&ctx).await {
        Ok(rules) => {
            let rules = rules.into_iter().map(RetentionRuleView::from).collect();
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::GdprRetention { rules })),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&hash),
                theme,
                Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&hash),
                Page::Error("gdpr-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RolePluginForm {
    role_id: String,
    plugin: String,
    available: String,
    #[serde(default)]
    acknowledged: Option<String>,
}

fn parse_id_query(query: Option<&str>, param: &str) -> Result<Option<Uuid>, ()> {
    let Some(raw) = query.filter(|q| !q.is_empty()) else {
        return Ok(None);
    };
    let mut selected = None;
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(());
        };
        if key == param && selected.is_none() {
            let id = value.parse::<Uuid>().map_err(|_| ())?;
            if id.is_nil() {
                return Err(());
            }
            selected = Some(id);
        } else {
            return Err(());
        }
    }
    Ok(selected)
}

fn parse_plugins_query(query: Option<&str>) -> Result<Option<Uuid>, ()> {
    parse_id_query(query, "role")
}

struct PluginsContext {
    hash: [u8; 32],
    theme: shell::Look,
    enabled: Vec<&'static str>,
    roles: Vec<RoleChoice>,
}

struct PluginRenderOutcome {
    warning: Option<PluginDependencyWarning>,
    notice: Option<(&'static str, bool)>,
    status: StatusCode,
}

impl PluginRenderOutcome {
    fn ok(notice: Option<(&'static str, bool)>) -> Self {
        Self {
            warning: None,
            notice,
            status: StatusCode::OK,
        }
    }

    fn warning(warning: PluginDependencyWarning, status: StatusCode) -> Self {
        Self {
            warning: Some(warning),
            notice: None,
            status,
        }
    }

    fn error(key: &'static str, status: StatusCode) -> Self {
        Self {
            warning: None,
            notice: Some((key, true)),
            status,
        }
    }
}

async fn plugins_context(
    auth: &Arc<Auth>,
    headers: &HeaderMap,
) -> Result<PluginsContext, Response> {
    let Ok(hash) = session_hash(headers) else {
        return Err(render(
            auth.clone(),
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await);
    };
    let theme = look_cookies(headers);
    let enabled = match session_menu(auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return Err(refusal),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match role_plugins::roles(&ctx).await {
        Ok(roles) => Ok(PluginsContext {
            hash,
            theme,
            enabled,
            roles,
        }),
        Err(ActionError::Denied) => Err(render_themed(
            auth.clone(),
            Some(&hash),
            theme,
            Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
            StatusCode::FORBIDDEN,
        )
        .await),
        Err(_) => Err(render_with_session(
            auth.clone(),
            Some(&hash),
            Page::Error("plugins-retry"),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await),
    }
}

async fn render_plugins_for_role(
    auth: Arc<Auth>,
    state: PluginsContext,
    selected_role: RoleChoice,
    outcome: PluginRenderOutcome,
) -> Response {
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    let custom_roles: Vec<RoleChoice> = state.roles.into_iter().filter(|r| !r.superadmin).collect();
    match role_plugins::board(&ctx, selected_role.id).await {
        Ok(statuses) => {
            let rows = plugin_rows(&auth.kit, statuses);
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Plugins {
                        roles: custom_roles,
                        selected_role: Some(selected_role),
                        rows,
                        warning: outcome.warning,
                        notice: outcome.notice,
                    }),
                ),
                outcome.status,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Error("plugins-role-not-found")),
                ),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Error("plugins-owner-protected")),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("plugins-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn plugins_screen(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let state = match plugins_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(requested_role) = parse_plugins_query(uri.query()) else {
        return render_themed(
            auth,
            Some(&state.hash),
            state.theme,
            Page::Signed(state.enabled, Box::new(Page::Error("plugins-invalid"))),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let custom_roles: Vec<RoleChoice> = state
        .roles
        .iter()
        .filter(|r| !r.superadmin)
        .cloned()
        .collect();
    let selected = match requested_role {
        Some(role_id) => match state.roles.iter().find(|r| r.id == role_id).cloned() {
            None => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(
                        state.enabled,
                        Box::new(Page::Error("plugins-role-not-found")),
                    ),
                    StatusCode::NOT_FOUND,
                )
                .await;
            }
            Some(role) if role.superadmin => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(
                        state.enabled,
                        Box::new(Page::Error("plugins-owner-protected")),
                    ),
                    StatusCode::BAD_REQUEST,
                )
                .await;
            }
            Some(role) => Some(role),
        },
        None => custom_roles.first().cloned(),
    };
    match selected {
        None => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Plugins {
                        roles: custom_roles,
                        selected_role: None,
                        rows: vec![],
                        warning: None,
                        notice: None,
                    }),
                ),
                StatusCode::OK,
            )
            .await
        }
        Some(role) => {
            render_plugins_for_role(auth, state, role, PluginRenderOutcome::ok(None)).await
        }
    }
}

pub(super) async fn switch_role_plugin(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<RolePluginForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match plugins_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(form)) = form else {
        return render_themed(
            auth,
            Some(&state.hash),
            state.theme,
            Page::Signed(state.enabled, Box::new(Page::Error("plugins-invalid"))),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(role_id) = form.role_id.trim().parse::<Uuid>() else {
        return render_themed(
            auth,
            Some(&state.hash),
            state.theme,
            Page::Signed(state.enabled, Box::new(Page::Error("plugins-invalid"))),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let selected_role = match state.roles.iter().find(|r| r.id == role_id).cloned() {
        None => {
            return render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Error("plugins-role-not-found")),
                ),
                StatusCode::NOT_FOUND,
            )
            .await;
        }
        Some(role) if role.superadmin => {
            return render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Error("plugins-owner-protected")),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
        Some(role) => role,
    };
    let available = match form.available.trim() {
        "true" => true,
        "false" => false,
        _ => {
            return render_plugins_for_role(
                auth,
                state,
                selected_role,
                PluginRenderOutcome::error("plugins-invalid", StatusCode::BAD_REQUEST),
            )
            .await;
        }
    };
    let acknowledged = match form.acknowledged.as_deref().map(str::trim) {
        None | Some("false" | "0" | "") => false,
        Some("true" | "1") => true,
        _ => {
            return render_plugins_for_role(
                auth,
                state,
                selected_role,
                PluginRenderOutcome::error("plugins-invalid", StatusCode::BAD_REQUEST),
            )
            .await;
        }
    };
    let plugin = form.plugin.trim().to_owned();
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    let make_warning = |blockers: Vec<String>| PluginDependencyWarning {
        role_id,
        role_name: selected_role.name.clone(),
        plugin_id: plugin.clone(),
        plugin_label: plugin_label(&auth.kit, &plugin),
        available,
        targets: blockers
            .into_iter()
            .map(|id| plugin_label(&auth.kit, &id))
            .collect(),
    };
    if !acknowledged {
        match role_plugins::preview(&ctx, role_id, &plugin, available).await {
            Ok(blockers) if !blockers.is_empty() => {
                let warning = make_warning(blockers);
                return render_plugins_for_role(
                    auth,
                    state,
                    selected_role,
                    PluginRenderOutcome::warning(warning, StatusCode::OK),
                )
                .await;
            }
            Ok(_) => {}
            Err(ActionError::Invalid) => {
                return render_plugins_for_role(
                    auth,
                    state,
                    selected_role,
                    PluginRenderOutcome::error("plugins-invalid", StatusCode::BAD_REQUEST),
                )
                .await;
            }
            Err(ActionError::NotFound) => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(
                        state.enabled,
                        Box::new(Page::Error("plugins-role-not-found")),
                    ),
                    StatusCode::NOT_FOUND,
                )
                .await;
            }
            Err(ActionError::Denied) => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                    StatusCode::FORBIDDEN,
                )
                .await;
            }
            Err(_) => {
                return render_with_session(
                    auth,
                    Some(&state.hash),
                    Page::Error("plugins-retry"),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await;
            }
        }
    }
    match actions::run::<role_plugins::SetForRole>(
        &ctx,
        RoleSwitch {
            role_id,
            plugin: plugin.clone(),
            available,
            acknowledged,
        },
    )
    .await
    {
        Ok(()) => {
            let notice_key = if available {
                "plugins-saved-restored"
            } else {
                "plugins-saved-restricted"
            };
            render_plugins_for_role(
                auth,
                state,
                selected_role,
                PluginRenderOutcome::ok(Some((notice_key, false))),
            )
            .await
        }
        Err(ActionError::Dependencies(blockers)) => {
            let warning = make_warning(blockers);
            render_plugins_for_role(
                auth,
                state,
                selected_role,
                PluginRenderOutcome::warning(warning, StatusCode::CONFLICT),
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_plugins_for_role(
                auth,
                state,
                selected_role,
                PluginRenderOutcome::error("plugins-invalid", StatusCode::BAD_REQUEST),
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(
                    state.enabled,
                    Box::new(Page::Error("plugins-role-not-found")),
                ),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("plugins-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

struct RolesContext {
    hash: [u8; 32],
    theme: shell::Look,
    enabled: Vec<&'static str>,
    board: RolesBoard,
}

async fn roles_board_context(
    auth: &Arc<Auth>,
    headers: &HeaderMap,
    retry_key: &'static str,
) -> Result<RolesContext, Response> {
    let Ok(hash) = session_hash(headers) else {
        return Err(render(
            auth.clone(),
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await);
    };
    let theme = look_cookies(headers);
    let enabled = match session_menu(auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return Err(refusal),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match roles::board(&ctx).await {
        Ok(board) => Ok(RolesContext {
            hash,
            theme,
            enabled,
            board,
        }),
        Err(ActionError::Denied) => Err(render_themed(
            auth.clone(),
            Some(&hash),
            theme,
            Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
            StatusCode::FORBIDDEN,
        )
        .await),
        Err(_) => Err(render_with_session(
            auth.clone(),
            Some(&hash),
            Page::Error(retry_key),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await),
    }
}

async fn roles_context(auth: &Arc<Auth>, headers: &HeaderMap) -> Result<RolesContext, Response> {
    roles_board_context(auth, headers, "roles-retry").await
}

async fn render_roles(
    auth: Arc<Auth>,
    state: RolesContext,
    editor: RoleEditorForm,
    notice: Option<(&'static str, bool)>,
    status: StatusCode,
) -> Response {
    render_themed(
        auth,
        Some(&state.hash),
        state.theme,
        Page::Signed(
            state.enabled,
            Box::new(Page::Roles {
                roles: state.board.roles,
                people: state.board.people,
                editor,
                notice,
            }),
        ),
        status,
    )
    .await
}

async fn refresh_roles(
    auth: Arc<Auth>,
    mut state: RolesContext,
    selected_role: Option<Uuid>,
    notice: (&'static str, bool),
    status: StatusCode,
) -> Response {
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match roles::board(&ctx).await {
        Ok(board) => {
            let editor = selected_role
                .and_then(|id| board.roles.iter().find(|r| r.id == id && !r.superadmin))
                .map(RoleEditorForm::from_card)
                .unwrap_or_default();
            state.board = board;
            render_roles(auth, state, editor, Some(notice), status).await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("roles-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

fn parse_role_level(value: &str) -> Result<Option<RoleLevel>, ()> {
    match value {
        "unset" => Ok(None),
        "off" => Ok(Some(RoleLevel::Off)),
        "own" => Ok(Some(RoleLevel::Own)),
        "team" => Ok(Some(RoleLevel::Team)),
        "all" => Ok(Some(RoleLevel::All)),
        _ => Err(()),
    }
}

fn parse_role_save_form(
    pairs: Vec<(String, String)>,
    catalogue: &[String],
) -> Result<RoleInput, RoleEditorForm> {
    let known: BTreeSet<&str> = catalogue.iter().map(String::as_str).collect();
    let mut seen_keys = BTreeSet::new();
    let mut role_id: Option<Uuid> = None;
    let mut name: Option<String> = None;
    let mut grid = Vec::new();
    let mut invalid = false;

    for (key, value) in pairs {
        if !seen_keys.insert(key.clone()) {
            invalid = true;
            continue;
        }
        match key.as_str() {
            "role_id" => {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    match trimmed.parse::<Uuid>() {
                        Ok(id) if !id.is_nil() => role_id = Some(id),
                        _ => invalid = true,
                    }
                }
            }
            "name" => name = Some(value),
            _ if key.starts_with("perm:") => {
                let cap = &key["perm:".len()..];
                if !known.contains(cap) {
                    invalid = true;
                    continue;
                }
                match parse_role_level(value.trim()) {
                    Ok(Some(level)) => grid.push(RoleCell {
                        capability: cap.to_owned(),
                        level,
                    }),
                    Ok(None) => {}
                    Err(()) => invalid = true,
                }
            }
            _ => invalid = true,
        }
    }

    let name = match name {
        Some(n) => n,
        None => {
            return Err(RoleEditorForm {
                id: role_id,
                name: String::new(),
                grid,
                owner_restricted: vec![],
            });
        }
    };
    if invalid {
        return Err(RoleEditorForm {
            id: role_id,
            name,
            grid,
            owner_restricted: vec![],
        });
    }
    Ok(RoleInput {
        id: role_id,
        name,
        grid,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AssignRoleForm {
    person: String,
    role: String,
    assigned: String,
}

pub(super) async fn roles_screen(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let state = match roles_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(requested_role) = parse_plugins_query(uri.query()) else {
        return render_themed(
            auth,
            Some(&state.hash),
            state.theme,
            Page::Signed(state.enabled, Box::new(Page::Error("roles-invalid"))),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let editor = match requested_role {
        None => RoleEditorForm::default(),
        Some(role_id) => match state.board.roles.iter().find(|r| r.id == role_id) {
            None => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(state.enabled, Box::new(Page::Error("roles-not-found"))),
                    StatusCode::NOT_FOUND,
                )
                .await;
            }
            Some(role) if role.superadmin => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(
                        state.enabled,
                        Box::new(Page::Error("roles-owner-protected")),
                    ),
                    StatusCode::BAD_REQUEST,
                )
                .await;
            }
            Some(role) => RoleEditorForm::from_card(role),
        },
    };
    render_roles(auth, state, editor, None, StatusCode::OK).await
}

pub(super) async fn save_role(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match roles_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(pairs)) = form else {
        return render_roles(
            auth,
            state,
            RoleEditorForm::default(),
            Some(("roles-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(catalogue) = roles::catalogue() else {
        return render_with_session(
            auth,
            Some(&state.hash),
            Page::Error("roles-retry"),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
    };
    let input = match parse_role_save_form(pairs, &catalogue) {
        Ok(input) => input,
        Err(mut preserved) => {
            preserved.owner_restricted = preserved
                .id
                .and_then(|id| state.board.roles.iter().find(|r| r.id == id))
                .map(|r| r.owner_restricted.clone())
                .unwrap_or_default();
            return render_roles(
                auth,
                state,
                preserved,
                Some(("roles-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
    };
    let owner_restricted = input
        .id
        .and_then(|id| state.board.roles.iter().find(|r| r.id == id))
        .map(|r| r.owner_restricted.clone())
        .unwrap_or_default();
    let preserved = RoleEditorForm {
        id: input.id,
        name: input.name.clone(),
        grid: input.grid.clone(),
        owner_restricted,
    };
    let target_id = input.id;
    let owner_target =
        target_id.is_some_and(|id| state.board.roles.iter().any(|r| r.id == id && r.superadmin));
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match actions::run::<roles::Save>(&ctx, input).await {
        Ok(saved_id) => {
            refresh_roles(
                auth,
                state,
                Some(saved_id),
                ("roles-saved-ok", false),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_roles(
                auth,
                state,
                preserved,
                Some(("roles-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Conflict) => {
            render_roles(
                auth,
                state,
                preserved,
                Some(("roles-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-not-found", true)),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Denied) if owner_target => {
            render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-owner-protected", true)),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(ActionError::Denied) => {
            refresh_roles(
                auth,
                state,
                target_id,
                ("roles-owner-restricted", true),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("roles-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn assign_role(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<AssignRoleForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match roles_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(form)) = form else {
        return render_roles(
            auth,
            state,
            RoleEditorForm::default(),
            Some(("roles-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(person) = form.person.trim().parse::<Uuid>() else {
        return render_roles(
            auth,
            state,
            RoleEditorForm::default(),
            Some(("roles-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(role) = form.role.trim().parse::<Uuid>() else {
        return render_roles(
            auth,
            state,
            RoleEditorForm::default(),
            Some(("roles-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let assigned = match form.assigned.trim() {
        "true" => true,
        "false" => false,
        _ => {
            return render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
    };
    let owner_target = state
        .board
        .roles
        .iter()
        .any(|r| r.id == role && r.superadmin);
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match actions::run::<roles::Assign>(
        &ctx,
        AssignInput {
            person,
            role,
            assigned,
        },
    )
    .await
    {
        Ok(()) => {
            refresh_roles(
                auth,
                state,
                Some(role),
                ("roles-assigned-ok", false),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Conflict) => {
            render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-assign-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-target-not-found", true)),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Denied) if owner_target => {
            render_roles(
                auth,
                state,
                RoleEditorForm::default(),
                Some(("roles-owner-protected", true)),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("roles-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

struct GroupsContext {
    hash: [u8; 32],
    theme: shell::Look,
    enabled: Vec<&'static str>,
    board: GroupsBoard,
}

async fn groups_context(auth: &Arc<Auth>, headers: &HeaderMap) -> Result<GroupsContext, Response> {
    let Ok(hash) = session_hash(headers) else {
        return Err(render(
            auth.clone(),
            Page::Login(Some("session-expired")),
            StatusCode::UNAUTHORIZED,
        )
        .await);
    };
    let theme = look_cookies(headers);
    let enabled = match session_menu(auth, &hash).await {
        Ok(enabled) => enabled,
        Err(refusal) => return Err(refusal),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match groups::board(&ctx).await {
        Ok(board) => Ok(GroupsContext {
            hash,
            theme,
            enabled,
            board,
        }),
        Err(ActionError::Denied) => Err(render_themed(
            auth.clone(),
            Some(&hash),
            theme,
            Page::Signed(enabled, Box::new(Page::Error("access-denied"))),
            StatusCode::FORBIDDEN,
        )
        .await),
        Err(_) => Err(render_with_session(
            auth.clone(),
            Some(&hash),
            Page::Error("groups-retry"),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await),
    }
}

async fn render_groups(
    auth: Arc<Auth>,
    state: GroupsContext,
    editor: GroupEditorForm,
    notice: Option<(&'static str, bool)>,
    status: StatusCode,
) -> Response {
    render_themed(
        auth,
        Some(&state.hash),
        state.theme,
        Page::Signed(
            state.enabled,
            Box::new(Page::Groups {
                groups: state.board.groups,
                people: state.board.people,
                editor,
                notice,
            }),
        ),
        status,
    )
    .await
}

async fn refresh_groups(
    auth: Arc<Auth>,
    mut state: GroupsContext,
    selected_group: Option<Uuid>,
    notice: (&'static str, bool),
    status: StatusCode,
) -> Response {
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match groups::board(&ctx).await {
        Ok(board) => {
            let editor = selected_group
                .and_then(|id| board.groups.iter().find(|g| g.id == id))
                .map(GroupEditorForm::from_row)
                .unwrap_or_default();
            state.board = board;
            render_groups(auth, state, editor, Some(notice), status).await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("groups-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveGroupForm {
    group_id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SetGroupMemberForm {
    group: String,
    person: String,
    member: String,
}

pub(super) async fn groups_screen(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let state = match groups_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(requested_group) = parse_id_query(uri.query(), "group") else {
        return render_themed(
            auth,
            Some(&state.hash),
            state.theme,
            Page::Signed(state.enabled, Box::new(Page::Error("groups-invalid"))),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let editor = match requested_group {
        None => GroupEditorForm::default(),
        Some(group_id) => match state.board.groups.iter().find(|g| g.id == group_id) {
            None => {
                return render_themed(
                    auth,
                    Some(&state.hash),
                    state.theme,
                    Page::Signed(state.enabled, Box::new(Page::Error("groups-not-found"))),
                    StatusCode::NOT_FOUND,
                )
                .await;
            }
            Some(group) => GroupEditorForm::from_row(group),
        },
    };
    render_groups(auth, state, editor, None, StatusCode::OK).await
}

pub(super) async fn save_group(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<SaveGroupForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match groups_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(form)) = form else {
        return render_groups(
            auth,
            state,
            GroupEditorForm::default(),
            Some(("groups-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let trimmed_id = form.group_id.trim();
    let id = if trimmed_id.is_empty() {
        None
    } else {
        match trimmed_id.parse::<Uuid>() {
            Ok(id) if !id.is_nil() => Some(id),
            _ => {
                return render_groups(
                    auth,
                    state,
                    GroupEditorForm {
                        id: None,
                        name: form.name,
                    },
                    Some(("groups-invalid", true)),
                    StatusCode::BAD_REQUEST,
                )
                .await;
            }
        }
    };
    let preserved = GroupEditorForm {
        id,
        name: form.name.clone(),
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match actions::run::<groups::Save>(
        &ctx,
        GroupInput {
            id,
            name: form.name,
        },
    )
    .await
    {
        Ok(saved_id) => {
            refresh_groups(
                auth,
                state,
                Some(saved_id),
                ("groups-saved-ok", false),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_groups(
                auth,
                state,
                preserved,
                Some(("groups-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Conflict) => {
            render_groups(
                auth,
                state,
                preserved,
                Some(("groups-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_groups(
                auth,
                state,
                GroupEditorForm::default(),
                Some(("groups-not-found", true)),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("groups-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

pub(super) async fn set_group_member(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<SetGroupMemberForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match groups_context(&auth, &headers).await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(form)) = form else {
        return render_groups(
            auth,
            state,
            GroupEditorForm::default(),
            Some(("groups-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Some(group) = form
        .group
        .trim()
        .parse::<Uuid>()
        .ok()
        .filter(|id| !id.is_nil())
    else {
        return render_groups(
            auth,
            state,
            GroupEditorForm::default(),
            Some(("groups-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Some(person) = form
        .person
        .trim()
        .parse::<Uuid>()
        .ok()
        .filter(|id| !id.is_nil())
    else {
        return render_groups(
            auth,
            state,
            GroupEditorForm::default(),
            Some(("groups-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let member = match form.member.trim() {
        "true" => true,
        "false" => false,
        _ => {
            return render_groups(
                auth,
                state,
                GroupEditorForm::default(),
                Some(("groups-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
    };
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match actions::run::<groups::SetMember>(
        &ctx,
        MemberInput {
            group,
            person,
            member,
        },
    )
    .await
    {
        Ok(()) => {
            refresh_groups(
                auth,
                state,
                Some(group),
                ("groups-member-saved-ok", false),
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_groups(
                auth,
                state,
                GroupEditorForm::default(),
                Some(("groups-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(ActionError::Conflict) => {
            render_groups(
                auth,
                state,
                GroupEditorForm::default(),
                Some(("groups-member-conflict", true)),
                StatusCode::CONFLICT,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_groups(
                auth,
                state,
                GroupEditorForm::default(),
                Some(("groups-target-not-found", true)),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("groups-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ViewAsForm {
    person: String,
}

async fn render_view_as(
    auth: Arc<Auth>,
    state: RolesContext,
    preview: Option<ViewAsPreview>,
    selected: Option<Uuid>,
    notice: Option<(&'static str, bool)>,
    status: StatusCode,
) -> Response {
    render_themed(
        auth,
        Some(&state.hash),
        state.theme,
        Page::Signed(
            state.enabled,
            Box::new(Page::ViewAs {
                people: state.board.people,
                preview,
                selected,
                notice,
            }),
        ),
        status,
    )
    .await
}

pub(super) async fn view_as_screen(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let state = match roles_board_context(&auth, &headers, "view-as-retry").await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    if uri.query().is_some_and(|q| !q.is_empty()) {
        return render_themed(
            auth,
            Some(&state.hash),
            state.theme,
            Page::Signed(state.enabled, Box::new(Page::Error("view-as-invalid"))),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    render_view_as(auth, state, None, None, None, StatusCode::OK).await
}

pub(super) async fn preview_view_as(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
    form: Result<Form<ViewAsForm>, FormRejection>,
) -> Response {
    if same_origin(&headers, &auth.origin).is_err() {
        return render(auth, Page::Error("access-denied"), StatusCode::FORBIDDEN).await;
    }
    let state = match roles_board_context(&auth, &headers, "view-as-retry").await {
        Ok(ok) => ok,
        Err(refusal) => return refusal,
    };
    let Ok(Form(form)) = form else {
        return render_view_as(
            auth,
            state,
            None,
            None,
            Some(("view-as-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    let Ok(person_id) = form.person.trim().parse::<Uuid>() else {
        return render_view_as(
            auth,
            state,
            None,
            None,
            Some(("view-as-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    };
    if person_id.is_nil() {
        return render_view_as(
            auth,
            state,
            None,
            None,
            Some(("view-as-invalid", true)),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &state.hash,
    };
    match view_as::preview(&ctx, person_id).await {
        Ok(preview) => {
            render_view_as(
                auth,
                state,
                Some(preview),
                Some(person_id),
                None,
                StatusCode::OK,
            )
            .await
        }
        Err(ActionError::NotFound) => {
            render_view_as(
                auth,
                state,
                None,
                None,
                Some(("view-as-not-found", true)),
                StatusCode::NOT_FOUND,
            )
            .await
        }
        Err(ActionError::Denied) => {
            render_themed(
                auth,
                Some(&state.hash),
                state.theme,
                Page::Signed(state.enabled, Box::new(Page::Error("access-denied"))),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(ActionError::Invalid) => {
            render_view_as(
                auth,
                state,
                None,
                None,
                Some(("view-as-invalid", true)),
                StatusCode::BAD_REQUEST,
            )
            .await
        }
        Err(_) => {
            render_with_session(
                auth,
                Some(&state.hash),
                Page::Error("view-as-retry"),
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await
        }
    }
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
    let theme = look_cookies(&headers);
    let ctx = Ctx {
        pool: &auth.pool,
        session_hash: &hash,
    };
    match actions::consent::list(&ctx).await {
        Ok(records) => {
            signed_render(auth, &hash, theme, Page::Consent(records, message), status).await
        }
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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InviteStartForm {
    email: String,
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InviteCompleteForm {
    email: String,
    challenge: String,
    totp: String,
    password: String,
}

pub(super) async fn invite_start_page(State(auth): State<Arc<Auth>>) -> Response {
    render(auth, Page::InviteStart(false), StatusCode::OK).await
}

pub(super) async fn invite_start(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<InviteStartForm>, FormRejection>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    let result = match form {
        Ok(Form(input)) => {
            let allowed = auth
                .invite_starts
                .lock()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                .allow(Instant::now(), peer.ip(), &input.email);
            if allowed && input.email.len() <= 254 {
                let key = Zeroizing::new(*auth.key);
                actions::invitation::start_setup(
                    &auth.pool,
                    key,
                    &input.email,
                    Zeroizing::new(input.code),
                )
                .await
                .ok()
                .map(|setup| (input.email, setup))
            } else {
                None
            }
        }
        Err(_) => None,
    };
    tokio::time::sleep_until(deadline).await;
    if let Some((email, setup)) = result {
        return Ok(render(
            auth,
            Page::InviteComplete {
                email,
                challenge: setup.challenge.to_string(),
                secret: setup.secret.to_string(),
            },
            StatusCode::OK,
        )
        .await);
    }
    Ok(render(auth, Page::InviteStart(true), StatusCode::BAD_REQUEST).await)
}

pub(super) async fn invite_complete(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<InviteCompleteForm>, FormRejection>,
) -> Result<Response, StatusCode> {
    same_origin(&headers, &auth.origin)?;
    let Ok(Form(input)) = form else {
        return Ok(render(auth, Page::InviteCompleteError, StatusCode::BAD_REQUEST).await);
    };
    let allowed = auth
        .invite_completions
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .allow(Instant::now(), peer.ip(), &input.email);
    if allowed
        && actions::invitation::complete_setup(
            &auth.pool,
            &auth.key,
            &input.email,
            Zeroizing::new(input.challenge),
            Zeroizing::new(input.totp),
            Zeroizing::new(input.password),
        )
        .await
        .is_ok()
    {
        let mut response = axum::response::Redirect::to("/sign-in").into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(response);
    }
    Ok(render(auth, Page::InviteCompleteError, StatusCode::BAD_REQUEST).await)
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
        shell::Look::default(),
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
    let response = render_document(
        Arc::new(kit),
        BrandOverride::default(),
        shell::Look::default(),
        Page::Login(None),
    )
    .await;
    let body = axum::body::to_bytes(response.into_body(), 100000)
        .await
        .unwrap();
    assert!(std::str::from_utf8(&body).unwrap().contains("/sign-in"));
}

#[cfg(test)]
async fn body_of_with_override_and_theme(
    page: Page,
    overrides: BrandOverride,
    theme: shell::Look,
) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    let response = render_document(Arc::new(kit), overrides, theme, page).await;
    let body = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

#[cfg(test)]
async fn body_of_with_override(page: Page, overrides: BrandOverride) -> String {
    body_of_with_override_and_theme(page, overrides, shell::Look::default()).await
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
    pages.push(Page::InviteStart(false));
    pages.push(Page::InviteStart(true));
    pages.push(Page::InviteComplete {
        email: "new@example.invalid".to_owned(),
        challenge: "00".repeat(32),
        secret: "JBSWY3DPEHPK3PXP".to_owned(),
    });
    pages.push(Page::InviteCompleteError);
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
        "activity-retry",
        "activity-invalid",
        "activity-not-found",
        "gdpr-retry",
        "plugins-invalid",
        "plugins-role-not-found",
        "plugins-owner-protected",
        "plugins-retry",
        "roles-invalid",
        "roles-not-found",
        "roles-owner-protected",
        "roles-retry",
        "groups-invalid",
        "groups-not-found",
        "groups-retry",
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
        Page::Roles {
            roles: vec![],
            people: vec![],
            editor: RoleEditorForm::default(),
            notice: None,
        },
        Page::Roles {
            roles: vec![
                RoleCard {
                    id: Uuid::from_u128(20),
                    name: "Owner".to_owned(),
                    superadmin: true,
                    members: 1,
                    grid: vec![],
                    owner_restricted: vec![],
                },
                RoleCard {
                    id: Uuid::from_u128(21),
                    name: "Coordinator".to_owned(),
                    superadmin: false,
                    members: 1,
                    grid: vec![
                        RoleCell {
                            capability: "my_work.view".to_owned(),
                            level: RoleLevel::All,
                        },
                        RoleCell {
                            capability: "leads.view".to_owned(),
                            level: RoleLevel::Off,
                        },
                    ],
                    owner_restricted: vec!["leads.view".to_owned()],
                },
            ],
            people: vec![
                RoleMember {
                    id: Uuid::from_u128(1),
                    name: "Owner Person".to_owned(),
                    status: "active".to_owned(),
                    is_owner: true,
                    role_ids: vec![Uuid::from_u128(20)],
                },
                RoleMember {
                    id: Uuid::from_u128(2),
                    name: "Invited Person".to_owned(),
                    status: "invited".to_owned(),
                    is_owner: false,
                    role_ids: vec![Uuid::from_u128(21)],
                },
            ],
            editor: RoleEditorForm {
                id: Some(Uuid::from_u128(21)),
                name: "Coordinator".to_owned(),
                grid: vec![RoleCell {
                    capability: "my_work.view".to_owned(),
                    level: RoleLevel::All,
                }],
                owner_restricted: vec!["leads.view".to_owned()],
            },
            notice: Some(("roles-saved-ok", false)),
        },
        Page::Groups {
            groups: vec![],
            people: vec![],
            editor: GroupEditorForm::default(),
            notice: None,
        },
        Page::Groups {
            groups: vec![
                GroupRow {
                    id: Uuid::from_u128(40),
                    name: "Operations".to_owned(),
                    members: vec![backbone_core::actions::groups::Member {
                        id: Uuid::from_u128(2),
                        name: "Invited Person".to_owned(),
                        status: "invited".to_owned(),
                    }],
                },
                GroupRow {
                    id: Uuid::from_u128(41),
                    name: "Night Shift".to_owned(),
                    members: vec![],
                },
            ],
            people: vec![
                GroupPerson {
                    id: Uuid::from_u128(1),
                    name: "Owner Person".to_owned(),
                    status: "active".to_owned(),
                },
                GroupPerson {
                    id: Uuid::from_u128(2),
                    name: "Invited Person".to_owned(),
                    status: "invited".to_owned(),
                },
            ],
            editor: GroupEditorForm {
                id: Some(Uuid::from_u128(40)),
                name: "Operations".to_owned(),
            },
            notice: Some(("groups-saved-ok", false)),
        },
        Page::Plugins {
            roles: vec![],
            selected_role: None,
            rows: vec![],
            warning: None,
            notice: None,
        },
        Page::Plugins {
            roles: vec![RoleChoice {
                id: Uuid::from_u128(10),
                name: "Operations".to_owned(),
                superadmin: false,
                members: 2,
            }],
            selected_role: Some(RoleChoice {
                id: Uuid::from_u128(10),
                name: "Operations".to_owned(),
                superadmin: false,
                members: 2,
            }),
            rows: vec![
                PluginRowView {
                    id: "my_work".to_owned(),
                    label: "My work".to_owned(),
                    company_enabled: true,
                    available: true,
                    requires: vec![],
                    dependents: vec!["Leads".to_owned()],
                },
                PluginRowView {
                    id: "leads".to_owned(),
                    label: "Leads".to_owned(),
                    company_enabled: false,
                    available: false,
                    requires: vec!["My work".to_owned()],
                    dependents: vec![],
                },
            ],
            warning: Some(PluginDependencyWarning {
                role_id: Uuid::from_u128(10),
                role_name: "Operations".to_owned(),
                plugin_id: "my_work".to_owned(),
                plugin_label: "My work".to_owned(),
                available: false,
                targets: vec!["Leads".to_owned()],
            }),
            notice: Some(("plugins-saved-restricted", false)),
        },
        Page::Plugins {
            roles: vec![RoleChoice {
                id: Uuid::from_u128(10),
                name: "Operations".to_owned(),
                superadmin: false,
                members: 1,
            }],
            selected_role: Some(RoleChoice {
                id: Uuid::from_u128(10),
                name: "Operations".to_owned(),
                superadmin: false,
                members: 1,
            }),
            rows: vec![],
            warning: Some(PluginDependencyWarning {
                role_id: Uuid::from_u128(10),
                role_name: "Operations".to_owned(),
                plugin_id: "leads".to_owned(),
                plugin_label: "Leads".to_owned(),
                available: true,
                targets: vec!["My work".to_owned()],
            }),
            notice: Some(("plugins-saved-restored", false)),
        },
        Page::ViewAs {
            people: vec![],
            preview: None,
            selected: None,
            notice: None,
        },
        Page::GdprTools {
            settings: Some(GdprSettingsTools {
                processing_count: 8,
                breach_count: 0,
                dpia_count: 0,
                retention_count: 8,
                retention_in_force: 1,
            }),
            people: Some(GdprPeopleTools {
                erasable_count: 0,
                held_count: 0,
            }),
            consent_active: 0,
            consent_total: 0,
        },
        Page::GdprTools {
            settings: Some(GdprSettingsTools {
                processing_count: 0,
                breach_count: 2,
                dpia_count: 3,
                retention_count: 0,
                retention_in_force: 0,
            }),
            people: Some(GdprPeopleTools {
                erasable_count: 3,
                held_count: 1,
            }),
            consent_active: 1,
            consent_total: 2,
        },
        Page::GdprTools {
            settings: Some(GdprSettingsTools {
                processing_count: processing::REGISTER_ROW_CAP + 1,
                breach_count: breach::REGISTER_ROW_CAP + 1,
                dpia_count: dpia::REGISTER_ROW_CAP + 1,
                retention_count: 8,
                retention_in_force: 0,
            }),
            people: None,
            consent_active: 0,
            consent_total: 0,
        },
        Page::GdprRetention { rules: vec![] },
        Page::GdprRetention {
            rules: RetentionDataType::ALL
                .into_iter()
                .enumerate()
                .map(|(i, data_type)| RetentionRuleView {
                    data_type,
                    retention_days: 90,
                    in_force: i % 2 == 0,
                    updated_at: "2026-12-20 12:00:00+00".to_owned(),
                })
                .collect(),
        },
        Page::ViewAs {
            people: vec![
                RoleMember {
                    id: Uuid::from_u128(1),
                    name: "Owner Person".to_owned(),
                    status: "active".to_owned(),
                    is_owner: true,
                    role_ids: vec![],
                },
                RoleMember {
                    id: Uuid::from_u128(2),
                    name: "Invited Person".to_owned(),
                    status: "invited".to_owned(),
                    is_owner: false,
                    role_ids: vec![],
                },
            ],
            preview: Some(ViewAsPreview {
                person: Uuid::from_u128(2),
                name: "Invited Person".to_owned(),
                status: "invited".to_owned(),
                owner: false,
                roles: vec!["Coordinator".to_owned()],
                plugins: vec![
                    PluginView {
                        plugin: "my_work".to_owned(),
                        available: true,
                    },
                    PluginView {
                        plugin: "leads".to_owned(),
                        available: false,
                    },
                ],
                capabilities: vec![
                    RoleCell {
                        capability: "my_work.view".to_owned(),
                        level: RoleLevel::All,
                    },
                    RoleCell {
                        capability: "leads.view".to_owned(),
                        level: RoleLevel::Off,
                    },
                ],
            }),
            selected: Some(Uuid::from_u128(2)),
            notice: None,
        },
        Page::ViewAs {
            people: vec![RoleMember {
                id: Uuid::from_u128(3),
                name: "Inactive Person".to_owned(),
                status: "inactive".to_owned(),
                is_owner: false,
                role_ids: vec![],
            }],
            preview: Some(ViewAsPreview {
                person: Uuid::from_u128(3),
                name: "Inactive Person".to_owned(),
                status: "inactive".to_owned(),
                owner: true,
                roles: vec![],
                plugins: vec![PluginView {
                    plugin: "my_work".to_owned(),
                    available: false,
                }],
                capabilities: vec![],
            }),
            selected: Some(Uuid::from_u128(3)),
            notice: Some(("view-as-not-found", true)),
        },
        Page::Activity {
            page: ActivityPage {
                items: vec![],
                next_before: None,
            },
            has_previous: false,
        },
        Page::Activity {
            page: ActivityPage {
                items: vec![
                    ActivityEntry {
                        id: Uuid::from_u128(10),
                        actor: ActorRef::Person(Uuid::from_u128(1)),
                        action: ActivityAction::PersonInvited,
                        subject: Uuid::from_u128(2),
                        occurred_at: "2026-12-20T12:00:00.000000Z".to_owned(),
                    },
                    ActivityEntry {
                        id: Uuid::from_u128(9),
                        actor: ActorRef::System,
                        action: ActivityAction::Unknown,
                        subject: Uuid::from_u128(3),
                        occurred_at: "2026-12-20T11:59:00.000000Z".to_owned(),
                    },
                ],
                next_before: Some(Uuid::from_u128(9)),
            },
            has_previous: true,
        },
        Page::Consent(Vec::new(), Some("consent-given-ok")),
        Page::Plugin("leads"),
        Page::PluginScreen(
            "projects",
            backbone_core::screens::Screen {
                title: "projects-tasks-title",
                blocks: vec![
                    backbone_core::screens::Block::Heading("projects-tasks-title"),
                    backbone_core::screens::Block::Text("projects-tasks-intro"),
                    backbone_core::screens::Block::Section(backbone_core::screens::Cell::Text(
                        "2027-01-15".to_owned(),
                    )),
                    backbone_core::screens::Block::Link {
                        label: "projects-calendar-next",
                        to: "calendar/2027-02".to_owned(),
                    },
                    backbone_core::screens::Block::Text("projects-calendar-today"),
                    backbone_core::screens::Block::Text("projects-calendar-empty"),
                    backbone_core::screens::Block::Text("projects-calendar-previous"),
                    backbone_core::screens::Block::Text("projects-calendar-title"),
                    backbone_core::screens::Block::Table {
                        head: vec!["projects-col-task", "projects-col-overdue"],
                        rows: vec![vec![
                            backbone_core::screens::Cell::Text("Book the venue".to_owned()),
                            backbone_core::screens::Cell::Label("projects-overdue"),
                        ]],
                        empty: "projects-tasks-empty",
                    },
                    backbone_core::screens::Block::Table {
                        head: vec!["projects-col-task"],
                        rows: Vec::new(),
                        empty: "projects-tasks-empty",
                    },
                    backbone_core::screens::Block::Table {
                        head: vec!["projects-col-task"],
                        rows: vec![vec![backbone_core::screens::Cell::Link {
                            text: "Book the venue".to_owned(),
                            to: "task/7".to_owned(),
                        }]],
                        empty: "projects-tasks-empty",
                    },
                    backbone_core::screens::Block::Form {
                        action: "duty_save",
                        back: "duties".to_owned(),
                        submit: "my-work-duty-save",
                        fields: vec![
                            backbone_core::screens::FormField {
                                name: "id",
                                label: "",
                                help: None,
                                kind: backbone_core::screens::FieldKind::Hidden("x".to_owned()),
                            },
                            backbone_core::screens::FormField {
                                name: "title",
                                label: "my-work-duty-title",
                                help: None,
                                kind: backbone_core::screens::FieldKind::Text("a\"b".to_owned()),
                            },
                            backbone_core::screens::FormField {
                                name: "starts_on",
                                label: "my-work-duty-starts",
                                help: None,
                                kind: backbone_core::screens::FieldKind::Date(
                                    "2027-01-15".to_owned(),
                                ),
                            },
                            backbone_core::screens::FormField {
                                name: "weekday",
                                label: "my-work-duty-weekday",
                                help: Some("my-work-duty-weekday-help"),
                                kind: backbone_core::screens::FieldKind::Choice {
                                    value: "2".to_owned(),
                                    options: vec![
                                        (
                                            "1".to_owned(),
                                            backbone_core::screens::Cell::Label(
                                                "my-work-weekday-1",
                                            ),
                                        ),
                                        (
                                            "2".to_owned(),
                                            backbone_core::screens::Cell::Text(
                                                "<b>x</b>".to_owned(),
                                            ),
                                        ),
                                    ],
                                },
                            },
                            backbone_core::screens::FormField {
                                name: "bank",
                                label: "my-work-duty-title",
                                help: None,
                                kind: backbone_core::screens::FieldKind::Secret,
                            },
                            backbone_core::screens::FormField {
                                name: "go_ahead",
                                label: "my-work-duty-go-ahead",
                                help: Some("my-work-duty-go-ahead-help"),
                                kind: backbone_core::screens::FieldKind::Check(true),
                            },
                        ],
                    },
                    backbone_core::screens::Block::Files {
                        field: "task",
                        item: "7".to_owned(),
                        back: "task/7".to_owned(),
                        items: vec![backbone_core::screens::FileRow {
                            name: "plan.pdf".to_owned(),
                            size: "2 KB".to_owned(),
                            to: "download/9".to_owned(),
                        }],
                        empty: "projects-files-empty",
                    },
                ],
            },
        ),
        Page::Error("page-missing"),
        Page::Menu,
    ] {
        pages.push(Page::Signed(enabled.clone(), Box::new(inner.clone())));
        pages.push(Page::Signed(Vec::new(), Box::new(inner)));
    }
    for notice_key in [
        "roles-assigned-ok",
        "roles-invalid",
        "roles-conflict",
        "roles-assign-conflict",
        "roles-not-found",
        "roles-target-not-found",
        "roles-owner-protected",
        "roles-owner-restricted",
    ] {
        pages.push(Page::Signed(
            enabled.clone(),
            Box::new(Page::Roles {
                roles: vec![],
                people: vec![],
                editor: RoleEditorForm::default(),
                notice: Some((notice_key, notice_key != "roles-assigned-ok")),
            }),
        ));
    }
    for notice_key in [
        "groups-member-saved-ok",
        "groups-invalid",
        "groups-conflict",
        "groups-member-conflict",
        "groups-not-found",
        "groups-target-not-found",
    ] {
        pages.push(Page::Signed(
            enabled.clone(),
            Box::new(Page::Groups {
                groups: vec![],
                people: vec![],
                editor: GroupEditorForm::default(),
                notice: Some((notice_key, notice_key != "groups-member-saved-ok")),
            }),
        ));
    }
    for notice_key in ["view-as-invalid", "view-as-not-found"] {
        pages.push(Page::Signed(
            enabled.clone(),
            Box::new(Page::ViewAs {
                people: vec![],
                preview: None,
                selected: None,
                notice: Some((notice_key, true)),
            }),
        ));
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
    for (theme, attr, next_label) in [
        (
            shell::Look {
                theme: Some(shell::Theme::Light),
                ..Default::default()
            },
            r#"data-theme="light""#,
            "Dark theme",
        ),
        (
            shell::Look {
                theme: Some(shell::Theme::Dark),
                ..Default::default()
            },
            r#"data-theme="dark""#,
            "Light theme",
        ),
    ] {
        let themed = body_of_with_override_and_theme(
            Page::Signed(vec!["my_work"], Box::new(Page::Menu)),
            BrandOverride::default(),
            theme,
        )
        .await;
        assert!(themed.contains(attr));
        assert!(themed.contains(next_label));
    }
}

/// The frame links only to what is switched on, marks the current page, and offers both the
/// sidebar and the small-screen bar. A plugin that is off never appears.
#[cfg(test)]
#[tokio::test]
async fn the_frame_lists_enabled_plugins_and_marks_the_current_page() {
    let owner = shell::Look {
        rights: sessions::AdminRights {
            owner: true,
            people: true,
            roles: true,
            settings: true,
        },
        ..Default::default()
    };
    let body = body_of_with_override_and_theme(
        Page::Signed(vec!["leads"], Box::new(Page::Plugin("leads"))),
        BrandOverride::default(),
        owner,
    )
    .await;
    assert!(body.contains(r#"href="/app/leads""#));
    assert!(!body.contains(r#"href="/app/payroll""#));
    assert!(body.contains(r#"aria-current="page""#));
    assert!(body.contains(r#"href="/menu""#));
    assert!(body.contains("Nothing here yet"));
    assert!(body.contains(r##"href="#main""##));
    assert_eq!(body.matches("<h1").count(), 1);
    assert!(body.contains(r#"href="/admin/people""#));
    assert!(body.contains(r#"href="/admin/roles""#));
    assert!(body.contains(r#"href="/admin/groups""#));
    assert!(body.contains(r#"href="/admin/plugins""#));
    assert!(body.contains(r#"href="/admin/brand""#));
    assert!(body.contains(r#"href="/admin/activity""#));
    assert!(body.contains(r#"href="/admin/gdpr""#));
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

#[cfg(test)]
#[tokio::test]
async fn activity_sentences_cover_every_action_and_safe_fallbacks() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    let actor_id = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
    let subject_id = Uuid::from_u128(0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_1111);
    let all_actions = [
        ActivityAction::CompanyInstalled,
        ActivityAction::SessionStarted,
        ActivityAction::SessionEnded,
        ActivityAction::ResetRequested,
        ActivityAction::ResetClaimed,
        ActivityAction::ResetDelivered,
        ActivityAction::ResetCleaned,
        ActivityAction::PasswordChanged,
        ActivityAction::PersonExportedSelf,
        ActivityAction::PersonExportedAdmin,
        ActivityAction::ConsentRecorded,
        ActivityAction::ConsentWithdrawn,
        ActivityAction::RegionalSaved,
        ActivityAction::PersonInvited,
        ActivityAction::PersonDeactivated,
        ActivityAction::PersonErased,
        ActivityAction::PersonHoldChanged,
        ActivityAction::RetentionSaved,
        ActivityAction::ProcessingActivitySaved,
        ActivityAction::ProcessingRegisterExported,
        ActivityAction::BreachRecorded,
        ActivityAction::BreachRevised,
        ActivityAction::BreachRegisterExported,
        ActivityAction::DpiaRecorded,
        ActivityAction::DpiaRevised,
        ActivityAction::DpiaRegisterExported,
        ActivityAction::RoleSaved,
        ActivityAction::RoleAssigned,
        ActivityAction::GroupSaved,
        ActivityAction::GroupMemberChanged,
        ActivityAction::ViewedAs,
        ActivityAction::PluginToggled,
        ActivityAction::PluginRoleChanged,
        ActivityAction::BrandUpdated,
        ActivityAction::Unknown,
    ];
    for action in all_actions {
        for actor in [ActorRef::Person(actor_id), ActorRef::System] {
            let entry = ActivityEntry {
                id: Uuid::from_u128(42),
                actor,
                action,
                subject: subject_id,
                occurred_at: "2026-12-20T18:30:05.123456Z".to_owned(),
            };
            let sentence = activity_sentence(&kit, &entry);
            assert!(!sentence.is_empty(), "empty sentence for {action:?}");
            assert!(
                sentence.contains(&subject_id.to_string()),
                "sentence missing subject ref for {action:?}: {sentence}"
            );
            assert!(
                !sentence.contains("core.") && !sentence.contains('{') && !sentence.contains('}'),
                "raw action or template leaked for {action:?}: {sentence}"
            );
        }
    }

    // Direction-ambiguous actions must not claim add vs remove / enable vs disable / place vs release.
    let role_assign = activity_sentence(
        &kit,
        &ActivityEntry {
            id: Uuid::from_u128(1),
            actor: ActorRef::Person(actor_id),
            action: ActivityAction::RoleAssigned,
            subject: subject_id,
            occurred_at: "2026-12-20T18:30:05.123456Z".to_owned(),
        },
    );
    let lower_role = role_assign.to_ascii_lowercase();
    assert!(
        !lower_role.contains("added")
            && !lower_role.contains("removed")
            && !lower_role.contains("assigned role")
            && !lower_role.contains("unassigned"),
        "role assignment sentence claimed direction: {role_assign}"
    );

    let plugin_role = activity_sentence(
        &kit,
        &ActivityEntry {
            id: Uuid::from_u128(2),
            actor: ActorRef::Person(actor_id),
            action: ActivityAction::PluginRoleChanged,
            subject: subject_id,
            occurred_at: "2026-12-20T18:30:05.123456Z".to_owned(),
        },
    );
    let lower_plugin_role = plugin_role.to_ascii_lowercase();
    assert!(
        !lower_plugin_role.contains("restricted")
            && !lower_plugin_role.contains("restored")
            && !lower_plugin_role.contains("allowed"),
        "plugin role sentence claimed direction: {plugin_role}"
    );

    // Unknown action collapses safely and rendered page contains no raw JSON, secrets, or personal data.
    let page_html = body_of(Page::Signed(
        vec![],
        Box::new(Page::Activity {
            page: ActivityPage {
                items: vec![
                    ActivityEntry {
                        id: Uuid::from_u128(10),
                        actor: ActorRef::Person(actor_id),
                        action: ActivityAction::from_action_name(
                            "custom.secret: Alice <alice@example.invalid> code=999111",
                        ),
                        subject: subject_id,
                        occurred_at: "2026-12-20T18:30:05.123456Z".to_owned(),
                    },
                    ActivityEntry {
                        id: Uuid::from_u128(9),
                        actor: ActorRef::System,
                        action: ActivityAction::ResetRequested,
                        subject: subject_id,
                        occurred_at: "2026-12-20T18:29:00Z".to_owned(),
                    },
                ],
                next_before: Some(Uuid::from_u128(9)),
            },
            has_previous: true,
        }),
    ))
    .await;
    assert!(page_html.contains("2026-12-20 18:30:05 UTC"));
    assert!(page_html.contains("2026-12-20 18:29:00 UTC"));
    assert!(page_html.contains("newest first"));
    assert!(page_html.contains("Reference numbers are shown instead of names"));
    assert!(!page_html.to_ascii_lowercase().contains("opaque"));
    assert!(page_html.contains(r#"href="/admin/activity""#));
    assert!(page_html.contains(&format!(
        r#"href="/admin/activity?before={}""#,
        Uuid::from_u128(9)
    )));
    assert!(page_html.contains("Back to latest"));
    assert!(page_html.contains("Older entries"));
    assert!(page_html.contains("wrap-anywhere"));
    assert!(page_html.contains("min-h-11"));
    assert!(!page_html.contains("Alice"));
    assert!(!page_html.contains("alice@example.invalid"));
    assert!(!page_html.contains("999111"));
    assert!(!page_html.contains("custom.secret"));
    let main_start = page_html.find("<main").unwrap();
    let main_end = page_html.find("</main>").unwrap();
    assert!(!page_html[main_start..main_end].contains("<form"));
    assert_eq!(page_html.matches("<h1").count(), 1);

    let people_html = body_of(Page::Signed(
        vec![],
        Box::new(Page::People {
            actor: Uuid::from_u128(1),
            rows: vec![PersonRow {
                id: Uuid::from_u128(2),
                name: "Staff Member".to_owned(),
                email: "staff@example.invalid".to_owned(),
                status: "active".to_owned(),
                roles: vec![],
                is_owner: false,
                held: false,
            }],
            invite: InviteForm::default(),
            notice: None,
        }),
    ))
    .await;
    assert!(people_html.contains("Cannot be undone."));
    assert!(
        people_html.contains("keeps activity history using reference numbers instead of names")
    );
    assert!(!people_html.to_ascii_lowercase().contains("opaque"));
}

#[cfg(test)]
#[test]
fn activity_query_parser_handles_valid_and_invalid_inputs() {
    let cursor = Uuid::from_u128(7);
    assert_eq!(parse_activity_query(None), Ok(ActivityQuery::default()));
    assert_eq!(parse_activity_query(Some("")), Ok(ActivityQuery::default()));
    assert_eq!(
        parse_activity_query(Some(&format!("before={cursor}&limit=25"))),
        Ok(ActivityQuery {
            before: Some(cursor),
            limit: Some(25),
        })
    );
    for bad in [
        "before=not-a-uuid",
        &format!("before={}", Uuid::nil()),
        "limit=0",
        "limit=101",
        &format!("before={cursor}&before={cursor}"),
        "extra=1",
        "barekey",
    ] {
        assert!(parse_activity_query(Some(bad)).is_err(), "accepted {bad}");
    }
}

#[cfg(test)]
#[test]
fn plugins_query_parser_handles_valid_and_invalid_inputs() {
    let role = Uuid::from_u128(11);
    assert_eq!(parse_plugins_query(None), Ok(None));
    assert_eq!(parse_plugins_query(Some("")), Ok(None));
    assert_eq!(
        parse_plugins_query(Some(&format!("role={role}"))),
        Ok(Some(role))
    );
    for bad in [
        "role=not-a-uuid",
        &format!("role={}", Uuid::nil()),
        &format!("role={role}&role={role}"),
        "extra=1",
        "barekey",
    ] {
        assert!(parse_plugins_query(Some(bad)).is_err(), "accepted {bad}");
    }
}

#[cfg(test)]
#[tokio::test]
async fn plugins_screen_renders_empty_state_switches_and_dependency_warning() {
    let role_id = Uuid::from_u128(12);
    let empty_html = body_of(Page::Signed(
        vec![],
        Box::new(Page::Plugins {
            roles: vec![],
            selected_role: None,
            rows: vec![],
            warning: None,
            notice: None,
        }),
    ))
    .await;
    assert!(empty_html.contains("No staff roles yet"));
    assert_eq!(empty_html.matches("<h1").count(), 1);

    let warned_html = body_of(Page::Signed(
        vec!["my_work", "leads"],
        Box::new(Page::Plugins {
            roles: vec![RoleChoice {
                id: role_id,
                name: "Operations".to_owned(),
                superadmin: false,
                members: 3,
            }],
            selected_role: Some(RoleChoice {
                id: role_id,
                name: "Operations".to_owned(),
                superadmin: false,
                members: 3,
            }),
            rows: vec![PluginRowView {
                id: "my_work".to_owned(),
                label: "My work".to_owned(),
                company_enabled: true,
                available: true,
                requires: vec![],
                dependents: vec!["Leads".to_owned()],
            }],
            warning: Some(PluginDependencyWarning {
                role_id,
                role_name: "Operations".to_owned(),
                plugin_id: "my_work".to_owned(),
                plugin_label: "My work".to_owned(),
                available: false,
                targets: vec!["Leads".to_owned()],
            }),
            notice: None,
        }),
    ))
    .await;
    assert!(warned_html.contains("Operations (3 staff)"));
    assert!(warned_html.contains("Dependency warning"));
    assert!(warned_html.contains("Leads"));
    assert!(warned_html.contains("Confirm change"));
    assert!(warned_html.contains(&format!(r#"href="/admin/plugins?role={role_id}""#)));
    assert!(warned_html.contains(r#"name="acknowledged" value="true""#));
    assert!(warned_html.contains("Restrict My work"));
}

#[cfg(test)]
#[test]
fn parse_role_save_form_handles_valid_unset_and_rejects_bad_input() {
    let catalogue = roles::catalogue().unwrap();
    let ok = parse_role_save_form(
        vec![
            ("role_id".to_owned(), String::new()),
            ("name".to_owned(), "Coordinator".to_owned()),
            ("perm:my_work.view".to_owned(), "all".to_owned()),
            ("perm:leads.view".to_owned(), "off".to_owned()),
            ("perm:leads.edit".to_owned(), "unset".to_owned()),
        ],
        &catalogue,
    )
    .unwrap();
    assert_eq!(ok.id, None);
    assert_eq!(ok.name, "Coordinator");
    assert_eq!(
        ok.grid,
        vec![
            RoleCell {
                capability: "my_work.view".to_owned(),
                level: RoleLevel::All,
            },
            RoleCell {
                capability: "leads.view".to_owned(),
                level: RoleLevel::Off,
            },
        ]
    );

    let role_id = Uuid::from_u128(99);
    let edited = parse_role_save_form(
        vec![
            ("role_id".to_owned(), role_id.to_string()),
            ("name".to_owned(), "Sales".to_owned()),
            ("perm:leads.edit".to_owned(), "team".to_owned()),
        ],
        &catalogue,
    )
    .unwrap();
    assert_eq!(edited.id, Some(role_id));

    for bad in [
        vec![
            ("name".to_owned(), "X".to_owned()),
            ("superadmin".to_owned(), "true".to_owned()),
        ],
        vec![
            ("name".to_owned(), "X".to_owned()),
            ("perm:superadmin".to_owned(), "all".to_owned()),
        ],
        vec![
            ("name".to_owned(), "X".to_owned()),
            ("perm:leads.view".to_owned(), "root".to_owned()),
        ],
        vec![
            ("name".to_owned(), "X".to_owned()),
            ("name".to_owned(), "Y".to_owned()),
        ],
        vec![
            ("role_id".to_owned(), Uuid::nil().to_string()),
            ("name".to_owned(), "X".to_owned()),
        ],
        vec![
            ("role_id".to_owned(), "not-a-uuid".to_owned()),
            ("name".to_owned(), "X".to_owned()),
        ],
        vec![("role_id".to_owned(), String::new())],
    ] {
        assert!(parse_role_save_form(bad, &catalogue).is_err());
    }
}

#[cfg(test)]
#[tokio::test]
async fn every_capability_in_catalogue_has_a_plain_label_and_roles_screen_renders() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
    for cap in roles::catalogue().unwrap() {
        let text = role_capability_label(&kit, &cap);
        assert!(!text.is_empty(), "empty label for {cap}");
        assert!(
            !text.contains('.') && !text.contains('_'),
            "raw id leaked in label for {cap}: {text}"
        );
    }

    let role_id = Uuid::from_u128(31);
    let html = body_of(Page::Signed(
        vec!["my_work"],
        Box::new(Page::Roles {
            roles: vec![
                RoleCard {
                    id: Uuid::from_u128(30),
                    name: "SuperAdmin".to_owned(),
                    superadmin: true,
                    members: 1,
                    grid: vec![],
                    owner_restricted: vec![],
                },
                RoleCard {
                    id: role_id,
                    name: "Coordinator".to_owned(),
                    superadmin: false,
                    members: 1,
                    grid: vec![
                        RoleCell {
                            capability: "my_work.view".to_owned(),
                            level: RoleLevel::All,
                        },
                        RoleCell {
                            capability: "leads.view".to_owned(),
                            level: RoleLevel::Off,
                        },
                    ],
                    owner_restricted: vec!["leads.view".to_owned()],
                },
            ],
            people: vec![RoleMember {
                id: Uuid::from_u128(32),
                name: "Asha Rao".to_owned(),
                status: "invited".to_owned(),
                is_owner: false,
                role_ids: vec![role_id],
            }],
            editor: RoleEditorForm {
                id: Some(role_id),
                name: "Coordinator".to_owned(),
                grid: vec![
                    RoleCell {
                        capability: "my_work.view".to_owned(),
                        level: RoleLevel::All,
                    },
                    RoleCell {
                        capability: "leads.view".to_owned(),
                        level: RoleLevel::Off,
                    },
                ],
                owner_restricted: vec!["leads.view".to_owned()],
            },
            notice: Some(("roles-saved-ok", false)),
        }),
    ))
    .await;
    for needle in [
        "Roles and permissions",
        "SuperAdmin",
        "Full access to every enabled feature. Cannot be edited or assigned here.",
        "Coordinator",
        "Open My work: All",
        "View leads: Off (owner switch)",
        "Restore in Plugins",
        &format!("/admin/plugins?role={role_id}"),
        "Asha Rao (Invited)",
        r#"action="/admin/roles/save""#,
        r#"action="/admin/roles/assign""#,
        r#"name="perm:my_work.view""#,
        r#"id="locked-leads.view" disabled"#,
        "Not set",
        "Off (blocked)",
        "Own",
        "Team",
        "All",
    ] {
        assert!(html.contains(needle), "roles screen missing {needle}");
    }
    assert_eq!(html.matches("<h1").count(), 1);
}

#[cfg(test)]
#[tokio::test]
async fn groups_screen_renders_group_list_detail_and_membership_forms() {
    let group_id = Uuid::from_u128(41);
    let empty_html = body_of(Page::Signed(
        vec!["my_work"],
        Box::new(Page::Groups {
            groups: vec![],
            people: vec![],
            editor: GroupEditorForm::default(),
            notice: None,
        }),
    ))
    .await;
    assert!(empty_html.contains("No groups yet"));
    assert!(empty_html.contains("Create a group below to start organising staff members."));
    assert_eq!(empty_html.matches("<h1").count(), 1);

    let html = body_of(Page::Signed(
        vec!["my_work"],
        Box::new(Page::Groups {
            groups: vec![
                GroupRow {
                    id: group_id,
                    name: "Operations".to_owned(),
                    members: vec![backbone_core::actions::groups::Member {
                        id: Uuid::from_u128(42),
                        name: "Asha Rao".to_owned(),
                        status: "invited".to_owned(),
                    }],
                },
                GroupRow {
                    id: Uuid::from_u128(43),
                    name: "Empty Crew".to_owned(),
                    members: vec![],
                },
            ],
            people: vec![GroupPerson {
                id: Uuid::from_u128(42),
                name: "Asha Rao".to_owned(),
                status: "invited".to_owned(),
            }],
            editor: GroupEditorForm {
                id: Some(group_id),
                name: "Operations".to_owned(),
            },
            notice: Some(("groups-saved-ok", false)),
        }),
    ))
    .await;
    for needle in [
        "Groups",
        "Group saved.",
        "Operations",
        "1 staff",
        "Editing now",
        "Asha Rao (Invited)",
        "Empty Crew",
        "0 staff",
        "No staff members in this group yet.",
        &format!("/admin/groups?group={group_id}"),
        "Edit group: Operations",
        r#"action="/admin/groups/save""#,
        r#"action="/admin/groups/member""#,
        "Add to group",
        "Remove from group",
    ] {
        assert!(html.contains(needle), "groups screen missing {needle}");
    }
    assert_eq!(html.matches("<h1").count(), 1);
}

#[cfg(test)]
#[tokio::test]
async fn view_as_screen_renders_banner_exit_and_effective_experience() {
    let person_id = Uuid::from_u128(51);
    let html = body_of(Page::Signed(
        vec!["my_work", "leads"],
        Box::new(Page::ViewAs {
            people: vec![
                RoleMember {
                    id: Uuid::from_u128(50),
                    name: "Owner Person".to_owned(),
                    status: "active".to_owned(),
                    is_owner: true,
                    role_ids: vec![],
                },
                RoleMember {
                    id: person_id,
                    name: "Asha Rao".to_owned(),
                    status: "invited".to_owned(),
                    is_owner: false,
                    role_ids: vec![],
                },
            ],
            preview: Some(ViewAsPreview {
                person: person_id,
                name: "Asha Rao".to_owned(),
                status: "invited".to_owned(),
                owner: false,
                roles: vec!["Coordinator".to_owned()],
                plugins: vec![
                    PluginView {
                        plugin: "my_work".to_owned(),
                        available: true,
                    },
                    PluginView {
                        plugin: "leads".to_owned(),
                        available: false,
                    },
                ],
                capabilities: vec![
                    RoleCell {
                        capability: "my_work.view".to_owned(),
                        level: RoleLevel::All,
                    },
                    RoleCell {
                        capability: "leads.view".to_owned(),
                        level: RoleLevel::Off,
                    },
                ],
            }),
            selected: Some(person_id),
            notice: None,
        }),
    ))
    .await;
    for needle in [
        "View as",
        "Read-only preview",
        "Viewing as Asha Rao",
        "Invited",
        "Coordinator",
        "You are still signed in as yourself.",
        "This staff member is invited and cannot sign in yet.",
        r#"href="/admin/view-as""#,
        "Exit view-as",
        "Menu preview",
        "My work",
        "Available",
        "Leads",
        "Not available",
        "Open My work: All",
        "View leads: No access",
        r#"action="/admin/view-as""#,
    ] {
        assert!(html.contains(needle), "view-as screen missing {needle}");
    }
    assert_eq!(html.matches("<h1").count(), 1);
}

#[cfg(test)]
#[tokio::test]
async fn gdpr_tools_and_retention_screens_render_scoped_links_empty_states_and_labels() {
    let full_html = body_of(Page::Signed(
        vec![],
        Box::new(Page::GdprTools {
            settings: Some(GdprSettingsTools {
                processing_count: 8,
                breach_count: 0,
                dpia_count: 0,
                retention_count: 8,
                retention_in_force: 0,
            }),
            people: Some(GdprPeopleTools {
                erasable_count: 0,
                held_count: 0,
            }),
            consent_active: 0,
            consent_total: 0,
        }),
    ))
    .await;
    for needle in [
        "GDPR tools",
        r#"href="/gdpr/processing-register.csv""#,
        r#"href="/gdpr/breach-register.csv""#,
        r#"href="/gdpr/breach-register.pdf""#,
        "Download breach register (PDF)",
        r#"href="/gdpr/dpia-register.csv""#,
        "No impact assessments recorded yet.",
        r#"href="/admin/gdpr/retention""#,
        r#"href="/admin/people""#,
        r#"href="/gdpr/consent""#,
        "8 processing activities recorded.",
        "No breaches recorded yet.",
        "8 data types configured (0 in force).",
        "No non-owner staff accounts are available to erase yet.",
        "You haven’t given consent for anything yet.",
    ] {
        assert!(full_html.contains(needle), "gdpr tools missing {needle}");
    }
    assert_eq!(full_html.matches("<h1").count(), 1);

    let settings_only = body_of(Page::Signed(
        vec![],
        Box::new(Page::GdprTools {
            settings: Some(GdprSettingsTools {
                processing_count: processing::REGISTER_ROW_CAP + 1,
                breach_count: 1,
                dpia_count: dpia::REGISTER_ROW_CAP + 1,
                retention_count: 0,
                retention_in_force: 0,
            }),
            people: None,
            consent_active: 1,
            consent_total: 2,
        }),
    ))
    .await;
    let settings_only_main = &settings_only
        [settings_only.find("<main").unwrap()..settings_only.find("</main>").unwrap()];
    assert!(!settings_only_main.contains(r#"href="/admin/people""#));
    assert!(!settings_only_main.contains(r#"href="/gdpr/processing-register.csv""#));
    assert!(settings_only_main.contains("5,000-row single-download limit"));
    assert!(settings_only_main.contains(r#"href="/gdpr/breach-register.csv""#));
    assert!(settings_only_main.contains(r#"href="/gdpr/breach-register.pdf""#));
    assert!(!settings_only_main.contains(r#"href="/gdpr/dpia-register.csv""#));
    assert_eq!(
        settings_only_main
            .matches("5,000-row single-download limit")
            .count(),
        2
    );
    assert!(settings_only_main.contains("No retention rules configured yet."));
    assert!(settings_only_main.contains("1 active consent records (2 total)."));

    let oversized_breach = body_of(Page::Signed(
        vec![],
        Box::new(Page::GdprTools {
            settings: Some(GdprSettingsTools {
                processing_count: 1,
                breach_count: breach::REGISTER_ROW_CAP + 1,
                dpia_count: 1,
                retention_count: 8,
                retention_in_force: 0,
            }),
            people: None,
            consent_active: 0,
            consent_total: 0,
        }),
    ))
    .await;
    let oversized_breach_main = &oversized_breach
        [oversized_breach.find("<main").unwrap()..oversized_breach.find("</main>").unwrap()];
    assert!(oversized_breach_main.contains(r#"href="/gdpr/processing-register.csv""#));
    assert!(oversized_breach_main.contains(r#"href="/gdpr/dpia-register.csv""#));
    assert!(!oversized_breach_main.contains(r#"href="/gdpr/breach-register.csv""#));
    assert!(!oversized_breach_main.contains(r#"href="/gdpr/breach-register.pdf""#));
    assert_eq!(
        oversized_breach_main
            .matches("5,000-row single-download limit")
            .count(),
        1
    );

    let people_only = body_of(Page::Signed(
        vec![],
        Box::new(Page::GdprTools {
            settings: None,
            people: Some(GdprPeopleTools {
                erasable_count: 2,
                held_count: 1,
            }),
            consent_active: 0,
            consent_total: 0,
        }),
    ))
    .await;
    let people_only_main =
        &people_only[people_only.find("<main").unwrap()..people_only.find("</main>").unwrap()];
    assert!(people_only_main.contains(r#"href="/admin/people""#));
    assert!(people_only_main.contains("2 non-owner staff accounts in the staff directory."));
    assert!(people_only_main.contains("1 currently under legal hold."));
    assert!(!people_only_main.contains(r#"href="/gdpr/processing-register.csv""#));
    assert!(!people_only_main.contains(r#"href="/gdpr/breach-register.csv""#));
    assert!(!people_only_main.contains(r#"href="/gdpr/breach-register.pdf""#));
    assert!(!people_only_main.contains(r#"href="/gdpr/dpia-register.csv""#));
    assert!(!people_only_main.contains(r#"href="/admin/gdpr/retention""#));

    let empty_retention = body_of(Page::Signed(
        vec![],
        Box::new(Page::GdprRetention { rules: vec![] }),
    ))
    .await;
    assert!(empty_retention.contains("No retention rules configured"));
    assert!(empty_retention.contains(r#"href="/admin/gdpr""#));
    assert_eq!(empty_retention.matches("<h1").count(), 1);

    let populated_retention = body_of(Page::Signed(
        vec![],
        Box::new(Page::GdprRetention {
            rules: RetentionDataType::ALL
                .into_iter()
                .enumerate()
                .map(|(i, data_type)| RetentionRuleView {
                    data_type,
                    retention_days: 90,
                    in_force: i == 0,
                    updated_at: "2026-12-20 12:00:00+00".to_owned(),
                })
                .collect(),
        }),
    ))
    .await;
    for needle in [
        "Retention rules",
        "Staff accounts",
        "Sessions",
        "Audit log",
        "In force",
        "Not in force",
        "90 days",
        "2026-12-20",
        r#"href="/admin/gdpr""#,
    ] {
        assert!(
            populated_retention.contains(needle),
            "retention screen missing {needle}"
        );
    }
    assert_eq!(
        populated_retention
            .matches("action=\"/admin/gdpr/retention\"")
            .count(),
        RetentionDataType::ALL.len()
    );
    assert!(!populated_retention.contains("value=\"2192\""));
    assert!(!populated_retention.contains("value=\"true\" selected"));
    assert_eq!(populated_retention.matches("<h1").count(), 1);
}

#[test]
fn downloads_name_a_csv_as_csv_and_redirect_targets_stay_inside_the_plugin() {
    assert!(
        attachment_disposition("payroll-2027-01.csv", "text/csv")
            .starts_with("attachment; filename=\"attachment.csv\"")
    );
    assert!(
        attachment_disposition("a.pdf", "application/pdf")
            .starts_with("attachment; filename=\"attachment.pdf\"")
    );
    for ok in ["run/abc", "items/problem/char/8", "a-b_c"] {
        assert!(is_safe_page(ok), "{ok}");
    }
    for bad in [
        "",
        "//evil",
        "a//b",
        "https://evil",
        "../x",
        "a.b",
        "a b",
        "a?b",
    ] {
        assert!(!is_safe_page(bad), "{bad}");
    }
}

#[tokio::test]
async fn a_masked_field_renders_as_a_password_box_that_is_always_empty() {
    use backbone_core::screens::{Block, FieldKind, FormField, Screen};
    let html = body_of(Page::Signed(
        vec![],
        Box::new(Page::PluginScreen(
            "payroll",
            Screen {
                title: "payroll-pay-title",
                blocks: vec![Block::Form {
                    action: "salary_set",
                    back: "pay".to_owned(),
                    submit: "payroll-salary-save",
                    fields: vec![FormField {
                        name: "bank_account",
                        label: "payroll-salary-account",
                        help: None,
                        kind: FieldKind::Secret,
                    }],
                }],
            },
        )),
    ))
    .await;
    assert!(html.contains(r#"type="password""#) && html.contains(r#"autocomplete="off""#));
    assert!(html.contains(r#"name="bank_account""#));
}
