//! A rule as WHEN / IF / THEN, built from selections (never free-form code).
use crate::catalogue::Step;
use backbone_core::actions::ActionError;
use serde::{Deserialize, Serialize};

pub const MAX_CONDITIONS: usize = 5;
pub const MAX_STEPS: usize = 5;
pub const NAME_MAX: usize = 80;
/// The most a condition on an amount owing may name, in the smallest currency unit.
pub const OWING_MAX: i64 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interval {
    Daily,
    Weekly,
    Monthly,
}

impl Interval {
    pub fn as_str(self) -> &'static str {
        match self {
            Interval::Daily => "daily",
            Interval::Weekly => "weekly",
            Interval::Monthly => "monthly",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "daily" => Some(Interval::Daily),
            "weekly" => Some(Interval::Weekly),
            "monthly" => Some(Interval::Monthly),
            _ => None,
        }
    }
}

/// WHEN.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    /// An event another plugin publishes, from the kinds this plugin listens to.
    Event(String),
    /// Once per interval, in company time.
    Schedule(Interval),
}

/// What an IF can look at. Only facts every event carries; record fields (a lead's stage, an
/// invoice total) wait until the owning plugin offers a read call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// 1 is Monday, 7 is Sunday, in company time.
    Weekday,
    /// 0 to 23, in company time.
    Hour,
    /// The kind of stage the event's lead is in: 0 open, 1 won, 2 lost. Read from Leads when
    /// the rule runs, so only for rules that start on a lead event, and only with is / is not.
    LeadStage,
    /// What the event's invoice still owes, in the smallest unit of its currency (pence, cents).
    /// Read from Finance when the rule runs, so only for rules that start on an invoice event.
    InvoiceOwing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Is,
    IsNot,
    AtLeast,
    AtMost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub field: Field,
    pub op: Op,
    pub value: i64,
}

/// What the conditions are tested against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub weekday: i64,
    pub hour: i64,
    /// Set only when a condition asks for it, from the Leads read call.
    pub lead_stage: Option<i64>,
    /// Set only when a condition asks for it, from the Finance read call.
    pub invoice_owing: Option<i64>,
}

impl Condition {
    pub fn validate(&self) -> Result<(), ActionError> {
        let ok = match self.field {
            Field::Weekday => (1..=7).contains(&self.value),
            Field::Hour => (0..=23).contains(&self.value),
            Field::LeadStage => {
                (0..=2).contains(&self.value) && matches!(self.op, Op::Is | Op::IsNot)
            }
            Field::InvoiceOwing => (0..=OWING_MAX).contains(&self.value),
        };
        if ok {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }

    pub fn holds(&self, facts: Facts) -> bool {
        let actual = match self.field {
            Field::Weekday => facts.weekday,
            Field::Hour => facts.hour,
            // A fact that was not read never matches, in either direction.
            Field::LeadStage => match facts.lead_stage {
                Some(stage) => stage,
                None => return false,
            },
            Field::InvoiceOwing => match facts.invoice_owing {
                Some(owing) => owing,
                None => return false,
            },
        };
        match self.op {
            Op::Is => actual == self.value,
            Op::IsNot => actual != self.value,
            Op::AtLeast => actual >= self.value,
            Op::AtMost => actual <= self.value,
        }
    }
}

/// A whole rule as the builder submits it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub name: String,
    pub trigger: Trigger,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    pub steps: Vec<Step>,
}

impl Draft {
    /// Shape checks that need no database. The trigger is checked against what this plugin
    /// listens to by the caller, and each step against the creator's grant by the action.
    pub fn validate(&self) -> Result<(), ActionError> {
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > NAME_MAX
            || name.chars().any(char::is_control)
            || self.steps.is_empty()
            || self.steps.len() > MAX_STEPS
            || self.conditions.len() > MAX_CONDITIONS
        {
            return Err(ActionError::Invalid);
        }
        for condition in &self.conditions {
            condition.validate()?;
        }
        for step in &self.steps {
            step.validate()?;
        }
        // "The lead" needs an event about a lead to start from.
        if (self
            .steps
            .iter()
            .any(|s| matches!(s, Step::SetLeadFollowUp { .. }))
            || self.needs_lead())
            && !matches!(&self.trigger, Trigger::Event(kind)
                if crate::catalogue::LEAD_EVENTS.contains(&kind.as_str()))
        {
            return Err(ActionError::Invalid);
        }
        // "The invoice" needs an event about an invoice to start from.
        if (self
            .steps
            .iter()
            .any(|s| matches!(s, Step::QueueInvoiceReminder))
            || self.needs_invoice())
            && !matches!(&self.trigger, Trigger::Event(kind)
                if crate::catalogue::INVOICE_EVENTS.contains(&kind.as_str()))
        {
            return Err(ActionError::Invalid);
        }
        // A rule must not start on what its own steps write, or it would feed itself.
        if let Trigger::Event(kind) = &self.trigger {
            let feeds_itself = self
                .steps
                .iter()
                .any(|s| s.entry().emits.iter().any(|e| e == kind));
            if feeds_itself {
                return Err(ActionError::Conflict);
            }
        }
        Ok(())
    }

    /// Some condition looks at the event's invoice.
    pub fn needs_invoice(&self) -> bool {
        self.conditions
            .iter()
            .any(|c| c.field == Field::InvoiceOwing)
    }

    /// Some condition looks at the event's lead.
    pub fn needs_lead(&self) -> bool {
        self.conditions.iter().any(|c| c.field == Field::LeadStage)
    }

    pub fn holds(&self, facts: Facts) -> bool {
        self.conditions.iter().all(|c| c.holds(facts))
    }
}

/// The company-local interval a scheduled run belongs to, as a short key.
pub fn period_key(interval: Interval, local: &str) -> Result<String, ActionError> {
    // `local` is `YYYY-MM-DD` followed by `|IYYY-"W"IW`.
    let (day, week) = local.split_once('|').ok_or(ActionError::Invalid)?;
    match interval {
        Interval::Daily => Ok(day.to_string()),
        Interval::Weekly => Ok(week.to_string()),
        Interval::Monthly => day.get(..7).map(str::to_string).ok_or(ActionError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn draft(trigger: Trigger) -> Draft {
        Draft {
            name: "Chase".into(),
            trigger,
            conditions: vec![],
            steps: vec![Step::CreateTask {
                project: Uuid::from_u128(1),
                assignee: Uuid::from_u128(2),
                title: "Follow up".into(),
                due_in_days: 1,
            }],
        }
    }

    #[test]
    fn conditions_compare_company_time_facts() {
        let facts = Facts {
            weekday: 3,
            hour: 9,
            lead_stage: None,
            invoice_owing: None,
        };
        let c = |field, op, value| Condition { field, op, value }.holds(facts);
        assert!(c(Field::Weekday, Op::Is, 3));
        assert!(!c(Field::Weekday, Op::IsNot, 3));
        assert!(c(Field::Hour, Op::AtLeast, 9));
        assert!(!c(Field::Hour, Op::AtMost, 8));
    }

    #[test]
    fn out_of_range_conditions_and_odd_names_are_invalid() {
        let mut d = draft(Trigger::Event("task.overdue".into()));
        assert!(d.validate().is_ok());
        d.conditions.push(Condition {
            field: Field::Hour,
            op: Op::Is,
            value: 24,
        });
        assert_eq!(d.validate(), Err(ActionError::Invalid));
        d.conditions.clear();
        d.name = "  ".into();
        assert_eq!(d.validate(), Err(ActionError::Invalid));
        d.name = "x".repeat(81);
        assert_eq!(d.validate(), Err(ActionError::Invalid));
    }

    #[test]
    fn a_rule_may_not_start_on_what_its_own_step_writes() {
        let d = draft(Trigger::Event("task.created".into()));
        assert_eq!(d.validate(), Err(ActionError::Conflict));
    }

    #[test]
    fn period_keys_follow_the_interval() {
        let local = "2026-12-22|2026-W52";
        assert_eq!(period_key(Interval::Daily, local).unwrap(), "2026-12-22");
        assert_eq!(period_key(Interval::Weekly, local).unwrap(), "2026-W52");
        assert_eq!(period_key(Interval::Monthly, local).unwrap(), "2026-12");
    }
}
