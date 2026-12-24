//! The signed-in frame: sidebar, top bar, mobile bottom bar, toasts and empty states.
//!
//! Every signed-in screen renders its content inside [`frame`]. To add a screen:
//! 1. Flip its entry in [`DESTINATIONS`] to `live: true` (label keys are already in the dictionary).
//! 2. Add a `Page` variant in `screens.rs` and render it through `signed`, which fetches the menu.
//! 3. Use [`toast`] for "saved" feedback and [`empty_state`] when there is nothing to list.
//!
//! The frame needs no script: it is plain HTML and CSS, so it works under the strict
//! content security policy. Navigation is for orientation only; every page still checks
//! permission on the server.

use backbone_core::{actions::sessions::AdminRights, brand::Kit, plugin::registry};
use leptos::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_value(value: &str) -> Option<Self> {
        match value.trim() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// How to draw the pages for one person.
#[derive(Clone, Copy, Default)]
pub struct Look {
    pub theme: Option<Theme>,
    /// Icon cards and short, plain words. Only the owner can have it.
    pub simple: bool,
    pub rights: AdminRights,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Account,
    Admin,
}

pub(super) struct Destination {
    pub href: &'static str,
    /// Dictionary key for the link text.
    pub label: &'static str,
    pub section: Section,
    /// `false` until the screen exists, so the menu never links to a missing page.
    pub live: bool,
    /// Who can open the screen, so nobody is offered a link that refuses them.
    pub open_to: fn(&AdminRights) -> bool,
}

/// Every place the shell can link to besides plugins. One entry per screen, in menu order.
pub(super) const DESTINATIONS: &[Destination] = &[
    Destination {
        href: "/settings/region",
        label: "regional",
        section: Section::Account,
        live: true,
        open_to: |r| r.settings,
    },
    Destination {
        href: "/gdpr/consent",
        label: "consent-title",
        section: Section::Account,
        live: true,
        open_to: |_| true,
    },
    Destination {
        href: "/admin/people",
        label: "admin-people",
        section: Section::Admin,
        live: true,
        open_to: |r| r.people,
    },
    Destination {
        href: "/admin/roles",
        label: "admin-roles",
        section: Section::Admin,
        live: true,
        open_to: |r| r.roles,
    },
    Destination {
        href: "/admin/groups",
        label: "admin-groups",
        section: Section::Admin,
        live: true,
        open_to: |r| r.roles,
    },
    Destination {
        href: "/admin/plugins",
        label: "admin-plugins",
        section: Section::Admin,
        live: true,
        open_to: |r| r.owner,
    },
    Destination {
        href: "/admin/view-as",
        label: "admin-view-as",
        section: Section::Admin,
        live: true,
        open_to: |r| r.roles,
    },
    Destination {
        href: "/admin/brand",
        label: "admin-brand",
        section: Section::Admin,
        live: true,
        open_to: |r| r.owner,
    },
    Destination {
        href: "/admin/activity",
        label: "admin-activity",
        section: Section::Admin,
        live: true,
        open_to: |r| r.owner,
    },
    Destination {
        href: "/admin/gdpr",
        label: "admin-gdpr",
        section: Section::Admin,
        live: true,
        open_to: |r| r.people || r.settings,
    },
];

pub(super) struct Link {
    pub href: String,
    pub label: String,
}

pub(super) struct Menu {
    pub apps: Vec<Link>,
    pub account: Vec<Link>,
    pub admin: Vec<Link>,
}

fn label(kit: &Kit, key: &str) -> String {
    kit.text(key).unwrap_or_else(|_| {
        debug_assert!(false, "missing label: {key}");
        String::new()
    })
}

/// Build the menu from the plugins the server says this person may open.
pub(super) fn menu(kit: &Kit, enabled: &[&'static str], rights: &AdminRights) -> Menu {
    let apps = registry()
        .map(|all| {
            all.values()
                .filter(|plugin| enabled.contains(&plugin.id.as_str()))
                .map(|plugin| Link {
                    href: format!("/app/{}", plugin.id),
                    label: label(kit, &plugin.menu.section),
                })
                .collect()
        })
        .unwrap_or_default();
    let of = |section| {
        DESTINATIONS
            .iter()
            .filter(|d| d.live && d.section == section && (d.open_to)(rights))
            .map(|d| Link {
                href: d.href.to_owned(),
                label: label(kit, d.label),
            })
            .collect()
    };
    Menu {
        apps,
        account: of(Section::Account),
        admin: of(Section::Admin),
    }
}

fn current(active: &str, href: &str) -> bool {
    active == href
        || active
            .strip_prefix(href)
            .is_some_and(|r| r.starts_with('/'))
}

fn links(items: &[Link], active: &str, class: &'static str) -> impl IntoView + use<> {
    let focus =
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary";
    let combined = if class.is_empty() {
        focus.to_owned()
    } else {
        format!("{class} {focus}")
    };
    items
        .iter()
        .map(|link| {
            let on = current(active, &link.href);
            view! {
                <li>
                    <a class=combined.clone() href=link.href.clone() aria-current=on.then_some("page")>{link.label.clone()}</a>
                </li>
            }
        })
        .collect_view()
}

fn group(
    title: String,
    items: &[Link],
    active: &str,
    class: &'static str,
) -> Option<impl IntoView + use<>> {
    (!items.is_empty()).then(|| {
        view! {
            <li class="menu-title text-base-content/80">{title}</li>
            {links(items, active, class)}
        }
    })
}

/// A short message that stays in view below the top bar and is announced by screen readers.
pub fn toast(text: String, error: bool) -> impl IntoView {
    let tone = if error {
        "alert-error"
    } else {
        "alert-success"
    };
    let live = if error { "assertive" } else { "polite" };
    view! {
        <div class="toast toast-center top-16 bottom-auto z-50 w-full max-w-md px-4">
            <p role=if error {"alert"} else {"status"} aria-live=live aria-atomic="true" class=format!("alert {tone} w-full")>{text}</p>
        </div>
    }
}

/// What to show when a list has nothing in it: say what is missing and what to do next.
pub fn empty_state(title: String, text: String) -> impl IntoView {
    view! {
        <section class="rounded-box border border-dashed border-base-300 bg-base-100 p-8 text-center grid gap-2">
            <h2 class="text-xl font-semibold">{title}</h2>
            <p class="text-base-content/80">{text}</p>
        </section>
    }
}

/// What to show while a hosted view or background operation is loading.
pub fn loading_state(title: String, text: String) -> impl IntoView {
    view! {
        <section role="status" aria-live="polite" aria-busy="true" class="rounded-box border border-base-300 bg-base-100 p-6 flex items-center gap-4">
            <span class="loading loading-spinner loading-md text-primary shrink-0" aria-hidden="true"></span>
            <div class="grid gap-1 text-left">
                <h2 class="text-lg font-semibold">{title}</h2>
                <p class="text-sm text-base-content/80">{text}</p>
            </div>
        </section>
    }
}

/// What to show when a page or hosted section encounters an error.
pub fn error_state(title: String, text: String) -> impl IntoView {
    view! {
        <section role="alert" aria-live="assertive" aria-atomic="true" class="rounded-box border border-error bg-base-100 p-6 grid gap-2">
            <h2 class="text-xl font-semibold">{title}</h2>
            <p class="text-base-content/80">{text}</p>
        </section>
    }
}

/// The full navigation as a page, for the "Menu" button on small screens.
pub(super) fn menu_list(menu: &Menu, active: &str, kit: &Kit) -> impl IntoView + use<> {
    view! {
        <ul class="menu w-full rounded-box bg-base-100 p-2 text-base">
            {group(label(kit, "nav-apps"), &menu.apps, active, "py-3")}
            {group(label(kit, "nav-account"), &menu.account, active, "py-3")}
            {group(label(kit, "nav-admin"), &menu.admin, active, "py-3")}
        </ul>
    }
}

/// One card of the simple view: icon, page, label key and the plugin it needs, if any.
type Card = (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
);

/// Every setting as a card, grouped by what the owner wants to do. The text under each title is
/// the same key with `-text` added.
const SIMPLE: &[(&str, &[Card])] = &[
    (
        "simple-company",
        &[
            ("🏢", "/admin/brand", "simple-brand", None),
            ("🌍", "/settings/region", "simple-region", None),
            ("🧩", "/admin/plugins", "simple-plugins", None),
        ],
    ),
    (
        "simple-people",
        &[
            ("👤", "/admin/people", "simple-staff", None),
            ("🔑", "/admin/roles", "simple-roles", None),
            ("👥", "/admin/groups", "simple-groups", None),
            ("👀", "/admin/view-as", "simple-view-as", None),
            ("📇", "/app/people/staff", "simple-jobs", Some("people")),
            (
                "🌴",
                "/app/people/leave/settings",
                "simple-leave",
                Some("people"),
            ),
        ],
    ),
    (
        "simple-work",
        &[
            (
                "📁",
                "/app/projects/projects",
                "simple-projects",
                Some("projects"),
            ),
            (
                "🔁",
                "/app/my_work/duties",
                "simple-duties",
                Some("my_work"),
            ),
            ("🤝", "/app/leads/setup", "simple-leads", Some("leads")),
            (
                "🤖",
                "/app/automation",
                "simple-automation",
                Some("automation"),
            ),
            (
                "💬",
                "/app/whatsapp/setup",
                "simple-whatsapp",
                Some("whatsapp"),
            ),
            ("📊", "/app/reports", "simple-reports", Some("reports")),
        ],
    ),
    (
        "simple-money",
        &[
            (
                "🧾",
                "/app/finance/customers",
                "simple-customers",
                Some("finance"),
            ),
            (
                "📅",
                "/app/finance/recurring",
                "simple-recurring",
                Some("finance"),
            ),
            (
                "🧮",
                "/app/payroll/items",
                "simple-pay-items",
                Some("payroll"),
            ),
            ("💰", "/app/payroll/pay", "simple-pay", Some("payroll")),
        ],
    ),
    (
        "simple-safety",
        &[
            ("📜", "/admin/activity", "simple-activity", None),
            ("🔒", "/admin/gdpr", "simple-gdpr", None),
            ("⏳", "/admin/gdpr/retention", "simple-retention", None),
            (
                "🗂️",
                "/app/finance/retention",
                "simple-finance-retention",
                Some("finance"),
            ),
            (
                "🗄️",
                "/app/payroll/retention",
                "simple-payroll-retention",
                Some("payroll"),
            ),
            ("✅", "/gdpr/consent", "simple-consent", None),
        ],
    ),
];

/// The owner's whole set of settings as large icon cards.
pub(super) fn simple_home(enabled: &[&'static str], kit: &Kit) -> impl IntoView + use<> {
    SIMPLE
        .iter()
        .filter_map(|(heading, cards)| {
            let cards: Vec<_> = cards
                .iter()
                .filter(|(.., plugin)| plugin.is_none_or(|id| enabled.contains(&id)))
                .map(|(icon, href, key, _)| {
                    view! {
                        <li class="card-motion rounded-box border border-base-300 bg-base-100">
                            <a class="flex h-full items-start gap-4 rounded-box p-4 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary" href=*href>
                                <span class="text-4xl leading-none" aria-hidden="true">{*icon}</span>
                                <span class="grid min-w-0 gap-1">
                                    <span class="text-lg font-semibold wrap-anywhere">{label(kit, key)}</span>
                                    <span class="text-base-content/80">{label(kit, &format!("{key}-text"))}</span>
                                </span>
                            </a>
                        </li>
                    }
                })
                .collect();
            (!cards.is_empty()).then(|| view! {
                <section class="grid gap-3" data-wide="">
                    <h2 class="text-xl font-semibold">{label(kit, heading)}</h2>
                    <ul class="grid gap-3 grid-cols-[repeat(auto-fill,minmax(min(100%,15rem),1fr))]">{cards}</ul>
                </section>
            })
        })
        .collect_view()
}

/// The owner's switch between the simple view and the full one.
pub(super) fn simple_switch(kit: &Kit, on: bool) -> impl IntoView + use<> {
    view! {
        <form method="post" action="/simple">
            <input type="hidden" name="simple" value=if on {"off"} else {"on"}/>
            <button class="btn btn-sm border-base-300 bg-base-100" type="submit" role="switch" aria-checked=if on {"true"} else {"false"}>
                <span class="toggle toggle-sm toggle-primary pointer-events-none" aria-checked=if on {"true"} else {"false"} aria-hidden="true"></span>
                {label(kit, "simple-view")}
            </button>
        </form>
    }
}

/// Wrap one signed-in screen: sidebar from tablet width up, bottom bar on phones.
pub(super) fn frame(
    kit: &Kit,
    (brand_name, has_logo): (&str, bool),
    menu: &Menu,
    active: &str,
    look: Look,
    title: String,
    content: AnyView,
) -> impl IntoView + use<> {
    let brand = brand_name.to_owned();
    let mark = |class: &'static str| {
        if has_logo {
            view! {<img class=class src="/assets/logo.png" alt=brand.clone()/>}.into_any()
        } else {
            view! {<span class="text-xl font-bold tracking-tight wrap-anywhere">{brand.clone()}</span>}
                .into_any()
        }
    };
    // Bottom bar: the first three places, then a button to the full list.
    let quick: Vec<&Link> = menu
        .apps
        .iter()
        .chain(&menu.account)
        .chain(&menu.admin)
        .take(3)
        .collect();
    let quick = quick
        .into_iter()
        .map(|link| {
            let on = current(active, &link.href);
            view! {
                <a class="flex min-h-14 items-center justify-center px-1 text-center text-sm font-semibold wrap-anywhere aria-[current=page]:bg-primary aria-[current=page]:text-primary-content focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-primary"
                    href=link.href.clone() aria-current=on.then_some("page")>{link.label.clone()}</a>
            }
        })
        .collect_view();
    let more = current(active, "/menu");
    let is_dark = look.theme == Some(Theme::Dark);
    let (next_theme, theme_label, theme_aria) = if is_dark {
        (
            "light",
            label(kit, "theme-light"),
            label(kit, "theme-switch-to-light"),
        )
    } else {
        (
            "dark",
            label(kit, "theme-dark"),
            label(kit, "theme-switch-to-dark"),
        )
    };
    let return_to = if active.is_empty() {
        "/menu".to_owned()
    } else {
        active.to_owned()
    };
    view! {
        <a href="#main" class="sr-only focus:not-sr-only focus:fixed focus:left-2 focus:top-2 focus:z-50 focus:rounded focus:bg-base-100 focus:px-3 focus:py-2 focus:text-base-content focus:outline-2 focus:outline-primary">{label(kit, "skip-to-content")}</a>
        <aside class="hidden md:flex fixed inset-y-0 left-0 w-56 lg:w-64 flex-col gap-4 overflow-y-auto border-r border-base-300 bg-base-100 p-4">
            <a class="self-start focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary" href="/menu">{mark("max-h-12 max-w-full")}</a>
            <nav aria-label=label(kit, "nav-main")>
                <ul class="menu w-full p-0">
                    {group(label(kit, "nav-apps"), &menu.apps, active, "")}
                    {group(label(kit, "nav-account"), &menu.account, active, "")}
                    {group(label(kit, "nav-admin"), &menu.admin, active, "")}
                </ul>
            </nav>
            <span class="mt-auto text-sm text-base-content/80">{label(kit, "vendor-credit")}</span>
        </aside>
        <header class="sticky top-0 z-30 flex items-center justify-between gap-2 border-b border-base-300 bg-base-100 px-3 py-2 sm:px-4 md:ml-56 md:justify-end lg:ml-64">
            <a class="min-w-0 md:hidden focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary" href="/menu">{mark("max-h-9 max-w-32")}</a>
            <div class="flex shrink-0 items-center gap-1">
                {look.rights.owner.then(|| view! {<div class="hidden md:block">{simple_switch(kit, look.simple)}</div>})}
                <form method="post" action="/theme">
                    <input type="hidden" name="theme" value=next_theme/>
                    <input type="hidden" name="next" value=return_to/>
                    <button class="btn btn-ghost btn-sm" type="submit" aria-label=theme_aria aria-pressed=is_dark.then_some("true")>{theme_label}</button>
                </form>
                <form method="post" action="/sign-out">
                    <button class="btn btn-ghost btn-sm" type="submit">{label(kit, "sign-out")}</button>
                </form>
            </div>
        </header>
        <main id="main" tabindex="-1" class="p-4 pb-28 sm:px-6 md:ml-56 md:py-8 lg:ml-64 lg:px-8 focus:outline-none">
            <div class="mx-auto grid w-full min-w-0 max-w-3xl has-data-wide:max-w-6xl gap-6">
                <h1 class="text-2xl sm:text-3xl font-semibold tracking-tight wrap-anywhere">{title}</h1>
                {content}
            </div>
        </main>
        <nav aria-label=label(kit, "nav-mobile") class="fixed inset-x-0 bottom-0 z-30 grid grid-flow-col auto-cols-fr border-t border-base-300 bg-base-100 pb-[env(safe-area-inset-bottom)] md:hidden">
            {quick}
            <a class="flex min-h-14 items-center justify-center px-1 text-center text-sm font-semibold aria-[current=page]:bg-primary aria-[current=page]:text-primary-content focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-primary"
                href="/menu" aria-current=more.then_some("page")>{label(kit, "nav-menu")}</a>
        </nav>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_link_matches_itself_and_its_sub_pages_only() {
        assert!(current("/admin/people", "/admin/people"));
        assert!(current("/admin/people/42", "/admin/people"));
        assert!(!current("/admin/people-old", "/admin/people"));
        assert!(!current("/admin", "/admin/people"));
    }

    #[test]
    fn destinations_are_unique_and_labelled() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
        let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for d in DESTINATIONS {
            assert!(seen.insert(d.href), "{} is listed twice", d.href);
            assert!(d.href.starts_with('/'));
            assert!(
                !kit.text(d.label).unwrap().is_empty(),
                "{} has no label",
                d.label
            );
        }
    }

    #[test]
    fn only_enabled_plugins_reach_the_menu() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
        let kit = Kit::load(&root, "default", include_str!("../../locales/en-GB.ftl")).unwrap();
        let all = registry().unwrap();
        for plugin in all.values() {
            assert!(!plugin.menu.icon.is_empty());
            assert!(
                !kit.text(&plugin.menu.section).unwrap().is_empty(),
                "{} menu section has no label",
                plugin.id
            );
        }
        let owner = AdminRights {
            owner: true,
            people: true,
            roles: true,
            settings: true,
        };
        // Staff without admin rights are not offered screens that would refuse them.
        let staff = menu(&kit, &["leads"], &AdminRights::default());
        assert!(staff.admin.is_empty());
        assert_eq!(staff.account.len(), 1);
        let hr = AdminRights {
            people: true,
            ..AdminRights::default()
        };
        let hr: Vec<_> = menu(&kit, &[], &hr)
            .admin
            .into_iter()
            .map(|l| l.href)
            .collect();
        assert_eq!(hr, ["/admin/people", "/admin/gdpr"]);
        let menu = menu(&kit, &["my_work", "leads"], &owner);
        assert_eq!(menu.apps.len(), 2);
        assert_eq!(menu.apps[0].href, "/app/leads");
        assert_eq!(menu.apps[0].label, "Leads");
        assert_eq!(menu.apps[1].href, "/app/my_work");
        assert_eq!(menu.apps[1].label, "My work");
        assert_eq!(menu.admin.len(), 8);
        assert_eq!(menu.admin[0].href, "/admin/people");
        assert_eq!(menu.admin[1].href, "/admin/roles");
        assert_eq!(menu.admin[2].href, "/admin/groups");
        assert_eq!(menu.admin[3].href, "/admin/plugins");
        assert_eq!(menu.admin[4].href, "/admin/view-as");
        assert_eq!(menu.admin[5].href, "/admin/brand");
        assert_eq!(menu.admin[6].href, "/admin/activity");
        assert_eq!(menu.admin[7].href, "/admin/gdpr");
        assert!(super::menu(&kit, &[], &owner).apps.is_empty());
    }

    #[test]
    fn shell_feedback_states_expose_accessible_semantics() {
        let ok = toast("Saved".to_owned(), false).to_html();
        assert!(ok.contains(r#"role="status""#));
        assert!(ok.contains(r#"aria-live="polite""#));
        assert!(ok.contains(r#"aria-atomic="true""#));
        assert!(ok.contains("alert-success"));

        let err = toast("Failed".to_owned(), true).to_html();
        assert!(err.contains(r#"role="alert""#));
        assert!(err.contains(r#"aria-live="assertive""#));
        assert!(err.contains(r#"aria-atomic="true""#));
        assert!(err.contains("alert-error"));

        let empty = empty_state("Empty".to_owned(), "Nothing here".to_owned()).to_html();
        assert!(empty.contains("Empty"));
        assert!(empty.contains("Nothing here"));

        let loading = loading_state("Loading".to_owned(), "Please wait".to_owned()).to_html();
        assert!(loading.contains(r#"role="status""#));
        assert!(loading.contains(r#"aria-busy="true""#));
        assert!(loading.contains("loading-spinner"));

        let error_box = error_state("Unavailable".to_owned(), "Try again".to_owned()).to_html();
        assert!(error_box.contains(r#"role="alert""#));
        assert!(error_box.contains("border-error"));
    }
}
