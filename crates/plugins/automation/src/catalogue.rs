//! The closed list of things a rule may do (decision 0042). Each entry names one cross-plugin
//! call from `core::calls` whose caller is `automation`, and the grant the rule's creator
//! must hold, today, for the call to run. A rule cannot name anything else.
use backbone_core::actions::ActionError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub const TITLE_MAX: usize = 120;
pub const DUE_DAYS_MAX: i64 = 365;

/// One THEN step as saved: an entry id plus its dropdown and text selections.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Create one task in a project, for one person, due some days after the run.
    CreateTask {
        project: Uuid,
        assignee: Uuid,
        title: String,
        due_in_days: i64,
    },
}

/// What the catalogue knows about an entry, for the builder dropdown and for the checks.
pub struct Entry {
    pub id: &'static str,
    /// Label key for the dropdown and the history, never English text.
    pub label: &'static str,
    /// The cross-plugin call in `core::calls`.
    pub call: &'static str,
    /// The creator must hold this grant when the rule runs.
    pub capability: &'static str,
    /// Event kinds the step can write. A rule may not trigger on what its own steps write.
    pub emits: &'static [&'static str],
}

pub const ENTRIES: [Entry; 1] = [Entry {
    id: "create_task",
    label: "automation-step-create-task",
    call: "projects.task_create_automated",
    capability: "projects.edit",
    emits: &["task.created"],
}];

impl Step {
    pub fn entry(&self) -> &'static Entry {
        match self {
            Step::CreateTask { .. } => &ENTRIES[0],
        }
    }

    pub fn validate(&self) -> Result<(), ActionError> {
        match self {
            Step::CreateTask {
                project,
                assignee,
                title,
                due_in_days,
            } => {
                let title = title.trim();
                if project.is_nil()
                    || assignee.is_nil()
                    || title.is_empty()
                    || title.chars().count() > TITLE_MAX
                    || title.chars().any(char::is_control)
                    || !(0..=DUE_DAYS_MAX).contains(due_in_days)
                {
                    return Err(ActionError::Invalid);
                }
                Ok(())
            }
        }
    }

    /// The call input for run `run` and step number `index`. The task key comes from the run,
    /// so doing the same step again for the same run creates nothing twice.
    pub fn call_input(&self, run: Uuid, index: usize, due_on: &str) -> Value {
        match self {
            Step::CreateTask {
                project,
                assignee,
                title,
                ..
            } => json!({
                "key": step_key(run, index),
                "project": project,
                "assignee": assignee,
                "title": title.trim(),
                "due_on": due_on,
            }),
        }
    }

    pub fn due_in_days(&self) -> i64 {
        match self {
            Step::CreateTask { due_in_days, .. } => *due_in_days,
        }
    }
}

/// A key that is the same every time for one run and step, and differs between steps.
pub fn step_key(run: Uuid, index: usize) -> Uuid {
    Uuid::from_u128(run.as_u128() ^ (index as u128 + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_names_a_call_that_automation_may_make() {
        for entry in &ENTRIES {
            assert!(
                backbone_core::calls::CALLS
                    .iter()
                    .any(|(name, caller)| *name == entry.call && *caller == "automation"),
                "{}",
                entry.id
            );
        }
    }

    #[test]
    fn step_keys_differ_by_step_and_repeat_for_one_run() {
        let run = Uuid::now_v7();
        assert_eq!(step_key(run, 0), step_key(run, 0));
        assert_ne!(step_key(run, 0), step_key(run, 1));
        assert_ne!(step_key(run, 0), step_key(Uuid::now_v7(), 0));
    }
}
