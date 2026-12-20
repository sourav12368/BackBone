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

use backbone_core::{brand::Kit, plugin::registry};
use leptos::prelude::*;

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
}

/// Every place the shell can link to besides plugins. One entry per screen, in menu order.
pub(super) const DESTINATIONS: &[Destination] = &[
    Destination {
        href: "/settings/region",
        label: "regional",
        section: Section::Account,
        live: true,
    },
    Destination {
        href: "/gdpr/consent",
        label: "consent-title",
        section: Section::Account,
        live: true,
    },
    Destination {
        href: "/admin/people",
        label: "admin-people",
        section: Section::Admin,
        live: true,
    },
    Destination {
        href: "/admin/roles",
        label: "admin-roles",
        section: Section::Admin,
        live: false,
    },
    Destination {
        href: "/admin/groups",
        label: "admin-groups",
        section: Section::Admin,
        live: false,
    },
    Destination {
        href: "/admin/plugins",
        label: "admin-plugins",
        section: Section::Admin,
        live: false,
    },
    Destination {
        href: "/admin/brand",
        label: "admin-brand",
        section: Section::Admin,
        live: true,
    },
    Destination {
        href: "/admin/activity",
        label: "admin-activity",
        section: Section::Admin,
        live: false,
    },
    Destination {
        href: "/admin/gdpr",
        label: "admin-gdpr",
        section: Section::Admin,
        live: false,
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
pub(super) fn menu(kit: &Kit, enabled: &[&'static str]) -> Menu {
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
            .filter(|d| d.live && d.section == section)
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
    items
        .iter()
        .map(|link| {
            let on = current(active, &link.href);
            view! {
                <li>
                    <a class=class href=link.href.clone() aria-current=on.then_some("page")>{link.label.clone()}</a>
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

/// A short message that stays in view and is announced by screen readers.
pub(super) fn toast(text: String, error: bool) -> impl IntoView {
    let tone = if error {
        "alert-error"
    } else {
        "alert-success"
    };
    view! {
        <div class="toast toast-top toast-center z-50 w-full max-w-md">
            <p role=if error {"alert"} else {"status"} class=format!("alert {tone} w-full")>{text}</p>
        </div>
    }
}

/// What to show when a list has nothing in it: say what is missing and what to do next.
pub(super) fn empty_state(title: String, text: String) -> impl IntoView {
    view! {
        <section class="rounded-box border border-dashed border-base-300 bg-base-100 p-8 text-center grid gap-2">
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

/// Wrap one signed-in screen: sidebar on wide screens, bottom bar on narrow ones.
pub(super) fn frame(
    kit: &Kit,
    brand_name: &str,
    has_logo: bool,
    menu: &Menu,
    active: &str,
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
                <a class="flex min-h-14 items-center justify-center px-1 text-center text-sm font-semibold wrap-anywhere aria-[current=page]:bg-primary aria-[current=page]:text-primary-content"
                    href=link.href.clone() aria-current=on.then_some("page")>{link.label.clone()}</a>
            }
        })
        .collect_view();
    let more = current(active, "/menu");
    view! {
        <a href="#main" class="sr-only focus:not-sr-only focus:absolute focus:z-50 focus:bg-base-100 focus:p-3">{label(kit, "skip-to-content")}</a>
        <aside class="hidden lg:flex fixed inset-y-0 left-0 w-64 flex-col gap-4 overflow-y-auto border-r border-base-300 bg-base-100 p-4">
            {mark("max-h-12 max-w-full self-start")}
            <nav aria-label=label(kit, "nav-main")>
                <ul class="menu w-full p-0">
                    {group(label(kit, "nav-apps"), &menu.apps, active, "")}
                    {group(label(kit, "nav-account"), &menu.account, active, "")}
                    {group(label(kit, "nav-admin"), &menu.admin, active, "")}
                </ul>
            </nav>
            <span class="mt-auto text-sm text-base-content/80">{label(kit, "vendor-credit")}</span>
        </aside>
        <header class="sticky top-0 z-30 flex items-center justify-between gap-3 border-b border-base-300 bg-base-100 px-4 py-2 lg:ml-64 lg:justify-end">
            <a class="min-w-0 lg:hidden" href="/menu">{mark("max-h-10 max-w-40")}</a>
            <form method="post" action="/sign-out">
                <button class="btn btn-ghost btn-sm" type="submit">{label(kit, "sign-out")}</button>
            </form>
        </header>
        <main id="main" class="p-4 pb-24 sm:p-8 lg:ml-64 lg:pb-8">
            <div class="mx-auto grid w-full min-w-0 max-w-3xl gap-6">
                <h1 class="text-3xl font-semibold tracking-tight wrap-anywhere">{title}</h1>
                {content}
            </div>
        </main>
        <nav aria-label=label(kit, "nav-mobile") class="fixed inset-x-0 bottom-0 z-30 grid grid-flow-col auto-cols-fr border-t border-base-300 bg-base-100 lg:hidden">
            {quick}
            <a class="flex min-h-14 items-center justify-center px-1 text-sm font-semibold aria-[current=page]:bg-primary aria-[current=page]:text-primary-content"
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
        let menu = menu(&kit, &["leads"]);
        assert_eq!(menu.apps.len(), 1);
        assert_eq!(menu.apps[0].href, "/app/leads");
        assert_eq!(menu.admin.len(), 2);
        assert_eq!(menu.admin[0].href, "/admin/people");
        assert_eq!(menu.admin[1].href, "/admin/brand");
        assert!(
            !menu.admin.iter().any(|link| link.href == "/admin/roles"),
            "screens that do not exist yet stay out of the menu"
        );
        assert!(super::menu(&kit, &[]).apps.is_empty());
    }
}
