//! Plugin screens as data (decision 0039). A plugin describes a page with these blocks and
//! the web crate renders it, so plugins never emit markup and every word comes from the
//! brand kit's labels.
use crate::actions::{ActionError, Ctx};

/// Show the saved policy separately from the suggestion. The count must be typed afresh.
pub fn retention_blocks(
    blocks: &mut Vec<Block>,
    kind: crate::actions::retention::DataType,
    preview: Option<(i32, String, i64)>,
) -> Result<(), ActionError> {
    use crate::actions::retention::DataType::*;
    blocks.push(Block::Heading(match kind {
        FinanceInvoices => "retention-type-finance_invoices",
        FinanceEmailAddresses => "retention-type-finance_email_addresses",
        FinanceUnusedCustomers => "retention-type-finance_unused_customers",
        FinanceDrafts => "retention-type-finance_drafts",
        PayrollRuns => "retention-type-payroll_runs",
        PayrollExports => "retention-type-payroll_exports",
        _ => return Err(ActionError::Invalid),
    }));
    if let Some(days) = kind.suggested_days() {
        blocks.push(Block::Value {
            label: "retention-suggestion",
            value: days.to_string(),
        });
    }
    let Some((days, date, count)) = preview else {
        blocks.push(Block::Text("gdpr-retention-not-in-force"));
        return Ok(());
    };
    blocks.push(Block::Text("gdpr-retention-in-force"));
    blocks.push(Block::Value {
        label: "retention-saved-days",
        value: days.to_string(),
    });
    blocks.push(Block::Value {
        label: "retention-cutoff",
        value: date,
    });
    blocks.push(Block::Value {
        label: "retention-count",
        value: count.to_string(),
    });
    if count > 0 {
        blocks.push(Block::Form {
            action: "retention_purge",
            back: "retention".into(),
            submit: "retention-purge",
            fields: vec![
                FormField {
                    name: "data_type",
                    label: "",
                    help: None,
                    kind: FieldKind::Hidden(kind.as_str().into()),
                },
                FormField {
                    name: "confirm_count",
                    label: "retention-confirm",
                    help: None,
                    kind: FieldKind::Text(String::new()),
                },
                FormField {
                    name: "reason",
                    label: "retention-reason",
                    help: None,
                    kind: FieldKind::Text(String::new()),
                },
            ],
        });
    }
    Ok(())
}
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{LazyLock, RwLock};

/// A label key from the glossary, or text that came from data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Label(&'static str),
    Text(String),
    /// Text that links to another page of the same plugin (`to` is the part after
    /// `/app/{id}/`).
    Link {
        text: String,
        to: String,
    },
    /// Text that links to a page of another plugin (`/app/{plugin}/{to}`). Whether the person
    /// may open that page is for that plugin to decide.
    LinkTo {
        text: String,
        plugin: &'static str,
        to: String,
    },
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
    /// A label and a value that came from data, shown set apart so it can be copied, such as a
    /// secret that is shown once.
    Value { label: &'static str, value: String },
    /// A form that posts its fields to the plugin action `action`
    /// (`POST /app/{id}/do/{action}`); after success the browser returns to `back`.
    Form {
        action: &'static str,
        back: String,
        fields: Vec<FormField>,
        submit: &'static str,
    },
    /// The files on one item, each a download link, and a form to add one. The form posts
    /// multipart to `/app/{id}/upload` with `field` set to `item` and the file in `file`;
    /// the server decides who may.
    Files {
        field: &'static str,
        item: String,
        /// Shown on the page the upload returns to (the part after `/app/{id}/`).
        back: String,
        items: Vec<FileRow>,
        empty: &'static str,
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
    /// Several choices at once; each ticked option is posted under the same field name.
    Many {
        values: Vec<String>,
        options: Vec<(String, Cell)>,
    },
    /// Longer text with line breaks.
    Area(String),
    /// A value to type but never to show back: a masked box that always starts empty.
    Secret,
    /// A large pasted block such as a CSV file: no length limit in the browser, shown in a
    /// fixed-width font. The server's own body limit still applies.
    Paste(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub name: String,
    /// Already formatted, such as `1.2 MB`.
    pub size: String,
    /// The part after `/app/{id}/`, such as `download/<id>`.
    pub to: String,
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

/// A file that arrived in staging, for a plugin to store.
#[derive(Debug, Clone)]
pub struct PendingUpload {
    /// The name the person's browser gave it, to be checked by the plugin.
    pub name: String,
    pub staging_key: crate::upload::StagingKey,
    pub size_bytes: i64,
}

/// Write a generated download only after its newly created, private file has
/// been unlinked. Even an error while writing must leave no named copy.
pub fn write_private(
    mut file: std::fs::File,
    path: &std::path::Path,
    bytes: &[u8],
) -> Result<std::fs::File, ActionError> {
    use std::io::{Seek, Write};
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    #[cfg(unix)]
    {
        let opened = file.metadata().map_err(|_| ActionError::Storage)?;
        let named = path.symlink_metadata().map_err(|_| ActionError::Storage)?;
        if !opened.is_file() || opened.dev() != named.dev() || opened.ino() != named.ino() {
            return Err(ActionError::Storage);
        }
    }
    std::fs::remove_file(path).map_err(|_| ActionError::Storage)?;
    // Refuse a second hard link or a path replacement during unlink.
    #[cfg(unix)]
    if file.metadata().map_err(|_| ActionError::Storage)?.nlink() != 0 {
        return Err(ActionError::Storage);
    }
    file.write_all(bytes).map_err(|_| ActionError::Storage)?;
    file.rewind().map_err(|_| ActionError::Storage)?;
    Ok(file)
}

/// A ready file opened for reading.
#[derive(Debug)]
pub struct DownloadFile {
    pub name: String,
    pub content_type: &'static str,
    pub size_bytes: u64,
    pub file: std::fs::File,
}

pub type UploadFuture<'a> = Pin<Box<dyn Future<Output = Result<(), ActionError>> + Send + 'a>>;
pub type DownloadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DownloadFile, ActionError>> + Send + 'a>>;

/// Stores one upload for the fields posted with it (the item the file belongs to).
pub type UploadFn =
    for<'a> fn(&'a Ctx<'a>, &'a [(String, String)], PendingUpload) -> UploadFuture<'a>;
/// Opens one download by the id in the link.
pub type DownloadFn = for<'a> fn(&'a Ctx<'a>, &'a str) -> DownloadFuture<'a>;

#[derive(Clone, Copy)]
pub struct FileHooks {
    pub upload: UploadFn,
    pub download: DownloadFn,
}

static FILE_HOOKS: LazyLock<RwLock<HashMap<&'static str, FileHooks>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Called once at start-up. The web layer only calls these after checking origin, session,
/// size and that the plugin is switched on.
pub fn register_files(plugin: &'static str, hooks: FileHooks) {
    if let Ok(mut all) = FILE_HOOKS.write() {
        all.insert(plugin, hooks);
    }
}

pub fn lookup_files(plugin: &str) -> Option<FileHooks> {
    FILE_HOOKS.read().ok()?.get(plugin).copied()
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
