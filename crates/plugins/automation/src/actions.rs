//! Automation actions. Saving and testing run under a person's session. Running a rule runs
//! under the event worker, which asks core for the rule creator's access (decision 0042).
pub mod consume;
pub mod engine;
pub mod rules;
#[cfg(test)]
mod tests;

/// Event kinds a rule may start on: what this plugin's manifest listens to.
pub fn listened_kinds() -> Vec<String> {
    backbone_core::plugin::registry()
        .ok()
        .and_then(|r| r.get(crate::ID))
        .map(|m| m.events.listens.clone())
        .unwrap_or_default()
}
