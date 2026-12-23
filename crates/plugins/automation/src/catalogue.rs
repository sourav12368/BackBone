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
    /// Move the next follow-up of the lead the event is about, to some days after the run.
    /// Only for rules that start on a lead event, so there is a lead to move.
    SetLeadFollowUp { in_days: i64 },
    /// Queue a payment reminder email for the invoice the event is about. Finance decides
    /// whether it is due (overdue, unpaid, not asked too often); a "not yet" is a normal answer.
    QueueInvoiceReminder,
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

pub const ENTRIES: [Entry; 3] = [
    Entry {
        id: "create_task",
        label: "automation-step-create-task",
        call: "projects.task_create_automated",
        capability: "projects.edit",
        emits: &["task.created"],
    },
    Entry {
        id: "set_lead_follow_up",
        label: "automation-step-set-lead-follow-up",
        call: "leads.followup_set_automated",
        capability: "leads.edit",
        emits: &["followup.set"],
    },
    Entry {
        id: "queue_invoice_reminder",
        label: "automation-step-queue-invoice-reminder",
        call: "finance.reminder_queue",
        capability: "finance.edit",
        emits: &["invoice.reminder_queued"],
    },
];

/// Events whose subject is an invoice. `payment.received` is about a payment, so it is not here.
pub const INVOICE_EVENTS: [&str; 2] = ["invoice.issued", "invoice.overdue"];

/// Events whose subject is a lead, so a step that acts on "the lead" may start from them.
pub const LEAD_EVENTS: [&str; 4] = [
    "lead.created",
    "lead.stage_changed",
    "followup.due",
    "followup.missed",
];

impl Step {
    pub fn entry(&self) -> &'static Entry {
        match self {
            Step::CreateTask { .. } => &ENTRIES[0],
            Step::SetLeadFollowUp { .. } => &ENTRIES[1],
            Step::QueueInvoiceReminder => &ENTRIES[2],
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
            Step::SetLeadFollowUp { in_days } => {
                if (0..=DUE_DAYS_MAX).contains(in_days) {
                    Ok(())
                } else {
                    Err(ActionError::Invalid)
                }
            }
            Step::QueueInvoiceReminder => Ok(()),
        }
    }

    /// The call input for run `run` and step number `index`. The task key comes from the run,
    /// so doing the same step again for the same run creates nothing twice.
    /// `subject` is what the starting event was about; steps that need one refuse without it.
    pub fn call_input(
        &self,
        run: Uuid,
        index: usize,
        due_on: &str,
        subject: Option<Uuid>,
    ) -> Result<Value, ActionError> {
        Ok(match self {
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
            Step::SetLeadFollowUp { .. } => json!({
                "lead": subject.filter(|s| !s.is_nil()).ok_or(ActionError::Invalid)?,
                "next_follow_up_on": due_on,
            }),
            Step::QueueInvoiceReminder => json!({
                "invoice": subject.filter(|s| !s.is_nil()).ok_or(ActionError::Invalid)?,
                "key": step_key(run, index),
            }),
        })
    }

    pub fn due_in_days(&self) -> i64 {
        match self {
            Step::CreateTask { due_in_days, .. } => *due_in_days,
            Step::SetLeadFollowUp { in_days } => *in_days,
            Step::QueueInvoiceReminder => 0,
        }
    }
}

/// A key that is the same every time for one run and step, and differs between steps and runs.
/// It is the start of a hash of both, so two different (run, step) pairs cannot give the same
/// key by the way their numbers combine.
pub fn step_key(run: Uuid, index: usize) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"backbone.automation.step\0");
    hash.update(run.as_bytes());
    hash.update((index as u64).to_be_bytes());
    let digest = hash.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    Uuid::from_bytes(bytes)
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
        // The old XOR key collided when a run id differed from another only in its low bits.
        let near = Uuid::from_u128(run.as_u128() ^ 1 ^ 2);
        assert_ne!(step_key(run, 1), step_key(near, 0));
        assert_ne!(step_key(run, 0), run);
    }
}
