//! The system actor for background work that no person started: sending a queued WhatsApp
//! message, recording its outcome, building a due digest (decision 0046).
//!
//! The actor holds no grants. Each action listed here reads and writes only rows that
//! already exist for a reason (a queued message, a due schedule) and takes the company from
//! those rows. Adding a name is a core change with a decision record.
use super::*;

/// The only actions that may declare [`AuthorityKind::System`].
pub const SYSTEM_ACTIONS: [&str; 8] = [
    "whatsapp.outbound_claim",
    "whatsapp.outbound_finish",
    "reports.digest_build_due",
    "reports.digest_mark",
    "reports.digest_email_queue",
    "reports.digest_whatsapp_send",
    "finance.recurring_run_due",
    "finance.overdue_mark_due",
];

/// The actor background actions run as.
pub const ACTOR: Uuid = deliveries::EVENT_WORKER;

pub(super) async fn authorize_dispatch(
    action_name: &str,
    tx: &mut Tx<'_>,
) -> Result<Access, ActionError> {
    if !SYSTEM_ACTIONS.contains(&action_name) {
        return Err(ActionError::Denied);
    }
    let (plugin, _) = action_name.split_once('.').ok_or(ActionError::Invalid)?;
    require_plugin_enabled(plugin, tx).await?;
    Ok(Access {
        actor: ACTOR,
        scope: Scope::Own,
        session_id: None,
        consumer: None,
        signed_source: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plugin_actions_are_listed() {
        for name in SYSTEM_ACTIONS {
            assert!(name.split_once('.').is_some_and(|(p, _)| p != "core"));
        }
    }
}
