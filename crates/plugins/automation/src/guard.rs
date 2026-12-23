//! Keeps rules from feeding each other. A rule may not listen for what its own steps write
//! (checked in `model`); this checks the longer way round, where rule A writes what rule B
//! listens for and B writes what A listens for, at save time. The run-time cap in `engine`
//! covers anything the static check cannot see.
use crate::actions::engine::decode;
use backbone_core::actions::{ActionError, Tx};
use uuid::Uuid;

/// At most this many runs for one company in a minute; later ones stop and are listed as
/// rules that did not finish.
pub const RUNS_PER_MINUTE: i64 = 120;

/// One enabled rule seen as a graph node: what it listens for and what its steps write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: Uuid,
    pub listens: Option<String>,
    pub writes: Vec<&'static str>,
}

/// True when following "writes what the next one listens for" from `start` leads back to it,
/// directly or through other rules.
pub fn closes_a_loop(nodes: &[Node], start: Uuid) -> bool {
    let mut seen = vec![start];
    let mut stack = vec![start];
    while let Some(id) = stack.pop() {
        let Some(from) = nodes.iter().find(|n| n.id == id) else {
            continue;
        };
        for next in nodes {
            let hears = next
                .listens
                .as_deref()
                .is_some_and(|kind| from.writes.contains(&kind));
            if !hears {
                continue;
            }
            if next.id == start {
                return true;
            }
            if !seen.contains(&next.id) {
                seen.push(next.id);
                stack.push(next.id);
            }
        }
    }
    false
}

/// Refuse a save or a switch-on that would put `rule` in a loop with the company's other
/// enabled rules. Call after the write, inside the same transaction, so a refusal rolls back.
pub async fn check_no_loop(company: Uuid, rule: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    type Row = (
        Uuid,
        Uuid,
        Option<String>,
        Option<String>,
        String,
        serde_json::Value,
        serde_json::Value,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, created_by, trigger_event, trigger_schedule, name, conditions, steps
         FROM automation_rule WHERE company_id=$1 AND enabled",
    )
    .bind(company)
    .fetch_all(&mut **tx)
    .await?;
    let mut nodes = Vec::new();
    for (id, by, event, schedule, name, conditions, steps) in rows {
        let Ok(draft) = decode(id, by, event, schedule, name, conditions, steps).draft else {
            continue;
        };
        nodes.push(Node {
            id,
            listens: match &draft.trigger {
                crate::model::Trigger::Event(kind) => Some(kind.clone()),
                crate::model::Trigger::Schedule(_) => None,
            },
            writes: draft
                .steps
                .iter()
                .flat_map(|s| s.entry().emits.iter().copied())
                .collect(),
        });
    }
    if closes_a_loop(&nodes, rule) {
        return Err(ActionError::Conflict);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(n: u128, listens: Option<&str>, writes: &[&'static str]) -> Node {
        Node {
            id: Uuid::from_u128(n),
            listens: listens.map(str::to_string),
            writes: writes.to_vec(),
        }
    }

    #[test]
    fn a_rule_that_hears_itself_is_a_loop() {
        let nodes = [node(1, Some("a.x"), &["a.x"])];
        assert!(closes_a_loop(&nodes, Uuid::from_u128(1)));
    }

    #[test]
    fn two_and_three_rules_in_a_circle_are_loops() {
        let two = [
            node(1, Some("a.x"), &["b.y"]),
            node(2, Some("b.y"), &["a.x"]),
        ];
        assert!(closes_a_loop(&two, Uuid::from_u128(1)));
        assert!(closes_a_loop(&two, Uuid::from_u128(2)));
        let three = [
            node(1, Some("a.x"), &["b.y"]),
            node(2, Some("b.y"), &["c.z"]),
            node(3, Some("c.z"), &["a.x"]),
        ];
        assert!(closes_a_loop(&three, Uuid::from_u128(2)));
    }

    #[test]
    fn a_chain_and_schedules_are_not_loops() {
        let chain = [
            node(1, Some("a.x"), &["b.y"]),
            node(2, Some("b.y"), &["c.z"]),
            node(3, Some("c.z"), &[]),
        ];
        for n in 1..=3 {
            assert!(!closes_a_loop(&chain, Uuid::from_u128(n)));
        }
        // A rule on a timer is never heard by another rule.
        let timer = [node(1, None, &["a.x"]), node(2, Some("a.x"), &[])];
        assert!(!closes_a_loop(&timer, Uuid::from_u128(1)));
        // A rule that feeds a loop without being in it is not itself refused.
        let feeder = [
            node(1, Some("z.z"), &["a.x"]),
            node(2, Some("a.x"), &["b.y"]),
            node(3, Some("b.y"), &["a.x"]),
        ];
        assert!(!closes_a_loop(&feeder, Uuid::from_u128(1)));
        assert!(closes_a_loop(&feeder, Uuid::from_u128(2)));
    }
}
