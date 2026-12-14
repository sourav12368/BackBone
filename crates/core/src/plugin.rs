use semver::{Version, VersionReq};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

#[derive(Deserialize)]
pub struct Capability {
    pub id: String,
}

#[derive(Deserialize)]
pub struct Menu {
    pub section: String,
    pub icon: String,
}

#[derive(Deserialize)]
pub struct Events {
    pub publishes: Vec<String>,
    pub listens: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub requires: Vec<String>,
    pub optional: Vec<String>,
    pub capabilities: Vec<Capability>,
    pub menu: Menu,
    pub events: Events,
}

impl Manifest {
    pub fn prerequisites(&self) -> impl Iterator<Item = &str> {
        self.requires
            .iter()
            .filter_map(|s| s.split_once(">=").map(|(id, _)| id))
            .filter(|id| *id != "core")
    }
}

pub type Registry = BTreeMap<String, Manifest>;

const SOURCES: &[(&str, &str)] = &[
    ("my_work", include_str!("../../plugins/my_work/plugin.toml")),
    (
        "projects",
        include_str!("../../plugins/projects/plugin.toml"),
    ),
    ("leads", include_str!("../../plugins/leads/plugin.toml")),
    ("people", include_str!("../../plugins/people/plugin.toml")),
    ("payroll", include_str!("../../plugins/payroll/plugin.toml")),
    (
        "whatsapp",
        include_str!("../../plugins/whatsapp/plugin.toml"),
    ),
    ("finance", include_str!("../../plugins/finance/plugin.toml")),
    (
        "automation",
        include_str!("../../plugins/automation/plugin.toml"),
    ),
    ("reports", include_str!("../../plugins/reports/plugin.toml")),
];

static REGISTRY: LazyLock<Result<Registry, &'static str>> = LazyLock::new(|| load(SOURCES));

pub fn registry() -> Result<&'static Registry, &'static str> {
    REGISTRY.as_ref().map_err(|e| *e)
}

fn load(sources: &[(&str, &str)]) -> Result<Registry, &'static str> {
    let mut plugins = Registry::new();
    let mut capabilities = BTreeSet::new();
    for &(id, source) in sources {
        let plugin: Manifest = toml::from_str(source).map_err(|_| "plugin.invalid")?;
        if id == "core" || plugin.id != id || plugins.contains_key(id) {
            return Err("plugin.identity");
        }
        for cap in &plugin.capabilities {
            if !cap.id.starts_with(&format!("{id}.")) || !capabilities.insert(cap.id.clone()) {
                return Err("plugin.capability");
            }
        }
        if !capabilities.contains(&format!("{id}.view")) {
            return Err("plugin.view");
        }
        plugins.insert(id.to_owned(), plugin);
    }
    let core = Version::new(1, 0, 0);
    for plugin in plugins.values() {
        let mut seen = BTreeSet::new();
        for req in &plugin.requires {
            let (id, version) = req.split_once(">=").ok_or("plugin.requirement")?;
            let bound = VersionReq::parse(&format!(">={version}")).map_err(|_| "plugin.version")?;
            let actual = if id == "core" {
                &core
            } else {
                &plugins.get(id).ok_or("plugin.missing")?.version
            };
            if !bound.matches(actual) || !seen.insert(id) {
                return Err("plugin.requirement");
            }
        }
        if !seen.contains("core") {
            return Err("plugin.core");
        }
    }
    let mut done = BTreeSet::new();
    while done.len() < plugins.len() {
        let previous = done.len();
        for plugin in plugins.values() {
            if plugin.prerequisites().all(|id| done.contains(id)) {
                done.insert(plugin.id.as_str());
            }
        }
        if previous == done.len() {
            return Err("plugin.cycle");
        }
    }
    Ok(plugins)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogue_is_consistent() {
        let plugins = registry().unwrap();
        assert_eq!(plugins.len(), 9);
        assert_eq!(
            plugins["leads"].prerequisites().collect::<Vec<_>>(),
            ["my_work"]
        );
    }

    #[test]
    fn invalid_boot_configuration_is_rejected() {
        let (id, source) = SOURCES[0];
        let cyclic = source.replace("core>=1.0", "core>=1.0\", \"my_work>=1.0");
        assert!(matches!(load(&[(id, &cyclic)]), Err("plugin.cycle")));
        assert!(matches!(load(&[SOURCES[1]]), Err("plugin.missing")));
        assert!(matches!(
            load(&[SOURCES[0], SOURCES[0]]),
            Err("plugin.identity")
        ));
    }
}
