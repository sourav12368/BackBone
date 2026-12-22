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
    /// Columns of cards. Moving a card posts `task`-style fields to the plugin action named
    /// `action` (`POST /app/{id}/do/{action}`), with the card's id in `id_field` and the
    /// column key in `column_field`. It works as plain forms and gains drag and drop with a
    /// small script; the server decides every move.
    Board {
        action: &'static str,
        id_field: &'static str,
        column_field: &'static str,
        columns: Vec<BoardColumn>,
    },
    /// A form that posts its fields to the plugin action `action`
    /// (`POST /app/{id}/do/{action}`); after success the browser returns to `back`.
    Form {
        action: &'static str,
        back: String,
        fields: Vec<FormField>,
        submit: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormField {
    pub name: &'static str,
    /// Label key. Hidden fields have none shown.
    pub label: &'static str,
    /// Optional help text, as a label key.
    pub help: Option<&'static str>,
    pub kind: FieldKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldKind {
    Text(String),
    /// `YYYY-MM-DD`
    Date(String),
    /// A single choice. `options` are `(value, shown text)`; an empty value means "none".
    Choice {
        value: String,
        options: Vec<(String, Cell)>,
    },
    /// Posts `on` when ticked and nothing when not.
    Check(bool),
    Hidden(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardColumn {
    /// The value posted as the new column, such as `doing`.
    pub key: &'static str,
    /// The column heading, as a label key.
    pub label: &'static str,
    pub cards: Vec<BoardCard>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardCard {
    pub id: String,
    pub title: String,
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

/// What a plugin does for one posted screen action: the action name and the form fields in
/// order. It runs the plugin's own action as the signed-in caller and returns the new column
/// key, or the error the action gave. Unknown names are `NotFound`.
pub type ScreenActionFn =
    for<'a> fn(&'a Ctx<'a>, &'a str, &'a [(String, String)]) -> ScreenActionFuture<'a>;

pub type ScreenActionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<String, ActionError>> + Send + 'a>>;

static SCREEN_ACTIONS: LazyLock<RwLock<HashMap<&'static str, ScreenActionFn>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Called once at start-up, like [`register`]. The web layer only forwards posted forms to it
/// after checking the origin, the session and that the plugin is switched on.
pub fn register_actions(plugin: &'static str, act: ScreenActionFn) {
    if let Ok(mut all) = SCREEN_ACTIONS.write() {
        all.insert(plugin, act);
    }
}

pub fn lookup_actions(plugin: &str) -> Option<ScreenActionFn> {
    SCREEN_ACTIONS.read().ok()?.get(plugin).copied()
}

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
