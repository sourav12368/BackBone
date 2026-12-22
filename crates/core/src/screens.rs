//! Plugin screens as data (decision 0039). A plugin describes a page with these blocks and
//! the web crate renders it, so plugins never emit markup and every word comes from the
//! brand kit's labels.
use crate::actions::{ActionError, Ctx};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{LazyLock, RwLock};

/// A label key from the glossary, or text that came from data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Label(&'static str),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A section heading, as a label key.
    Heading(&'static str),
    /// A heading made from data, such as a date.
    Section(Cell),
    /// A plain paragraph, as a label key.
    Text(&'static str),
    /// A link to another page of the same plugin. `to` is the part after `/app/{id}/`.
    Link { label: &'static str, to: String },
    /// A table. `empty` is the label shown when there are no rows.
    Table {
        head: Vec<&'static str>,
        rows: Vec<Vec<Cell>>,
        empty: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// Page title, as a label key.
    pub title: &'static str,
    pub blocks: Vec<Block>,
}

pub type ScreenFuture<'a> = Pin<Box<dyn Future<Output = Result<Screen, ActionError>> + Send + 'a>>;

/// Builds a plugin's screen for one sub-path (empty for its home) as the signed-in caller.
pub type ScreenFn = for<'a> fn(&'a Ctx<'a>, &'a str) -> ScreenFuture<'a>;

static SCREENS: LazyLock<RwLock<HashMap<&'static str, ScreenFn>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Called once at start-up for each linked plugin. A later call for the same id replaces it.
pub fn register(plugin: &'static str, screen: ScreenFn) {
    if let Ok(mut all) = SCREENS.write() {
        all.insert(plugin, screen);
    }
}

/// The registered screen function, if the plugin has one.
pub fn lookup(plugin: &str) -> Option<ScreenFn> {
    SCREENS.read().ok()?.get(plugin).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty<'a>(_: &'a Ctx<'a>, _: &'a str) -> ScreenFuture<'a> {
        Box::pin(async {
            Ok(Screen {
                title: "t",
                blocks: Vec::new(),
            })
        })
    }

    #[test]
    fn a_registered_screen_is_found_and_an_unknown_plugin_is_not() {
        register("screens-test", empty);
        assert!(lookup("screens-test").is_some());
        assert!(lookup("screens-unknown").is_none());
    }
}
