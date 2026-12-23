//! Cross-plugin calls through a closed core registry (decision 0041).
//!
//! A plugin may not read another plugin's tables or depend on its crate. When one needs
//! something done in another, it invokes a named call listed in [`CALLS`]. A call takes and
//! returns JSON, runs inside the caller's transaction under the caller's own [`Access`], and
//! returns the events it wants written. The calling action writes the one audit entry.
use crate::actions::{Access, ActionError, ActionEvent, Tx, require_plugin_enabled};
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{LazyLock, RwLock};

/// Every call that exists, with the one plugin that may invoke it. A name that is not here
/// cannot be registered or invoked; adding one is a core change with a decision record.
pub const CALLS: [(&str, &str); 9] = [
    ("projects.destination_check", "my_work"),
    ("projects.task_create_scheduled", "my_work"),
    // A rule creates one task as its creator (decision 0042). Same input and checks as the
    // scheduled call; the key is derived from the rule run, so a retry creates nothing twice.
    ("projects.task_create_automated", "automation"),
    ("finance.invoice_summary", "automation"),
    ("finance.reminder_queue", "automation"),
    ("leads.lead_find_by_phone", "whatsapp"),
    // A rule moves one lead's follow-up date as its creator (decision 0042).
    ("leads.followup_set_automated", "automation"),
    // A rule reads whether a lead's stage is open, won or lost (decision 0042).
    ("leads.lead_stage_kind", "automation"),
    ("whatsapp.digest_send", "reports"),
];

/// What a call returns: a JSON value, and events for the calling action to write.
#[derive(Debug, Default)]
pub struct CallOutput {
    pub value: Value,
    pub events: Vec<ActionEvent>,
}

pub type CallFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CallOutput, ActionError>> + Send + 'a>>;

/// A call's implementation: the caller's access, the JSON input and the caller's transaction.
pub type CallFn = for<'a, 'b> fn(&'a Access, Value, &'a mut Tx<'b>) -> CallFuture<'a>;

static REGISTRY: LazyLock<RwLock<HashMap<&'static str, CallFn>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Called once at start-up by the plugin that owns the call. A name that is not in
/// [`CALLS`], or a plugin registering another plugin's call, is refused.
pub fn register(name: &'static str, call: CallFn) -> Result<(), ActionError> {
    let owner = name.split_once('.').map(|(plugin, _)| plugin);
    if !CALLS.iter().any(|(listed, _)| *listed == name) || owner.is_none() {
        return Err(ActionError::Denied);
    }
    REGISTRY
        .write()
        .map_err(|_| ActionError::Denied)?
        .insert(name, call);
    Ok(())
}

/// Run one call as `caller`. Both the calling and the called plugin must be switched on at
/// this moment, the call must be on the list for this caller, and it must be registered.
pub async fn invoke(
    caller: &str,
    name: &str,
    access: &Access,
    tx: &mut Tx<'_>,
    input: Value,
) -> Result<CallOutput, ActionError> {
    let (_, allowed) = CALLS
        .iter()
        .find(|(listed, _)| *listed == name)
        .ok_or(ActionError::Denied)?;
    if *allowed != caller {
        return Err(ActionError::Denied);
    }
    let (called, _) = name.split_once('.').ok_or(ActionError::Invalid)?;
    require_plugin_enabled(caller, tx).await?;
    require_plugin_enabled(called, tx).await?;
    let call = REGISTRY
        .read()
        .map_err(|_| ActionError::Denied)?
        .get(name)
        .copied()
        .ok_or(ActionError::PluginDisabled)?;
    call(access, input, tx).await
}

#[cfg(test)]
mod tests;
