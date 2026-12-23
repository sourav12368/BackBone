//! The five starting rules a person can pick instead of building from nothing. Each is a
//! plain draft: picking one fills the builder, and the person still saves it, so the rule
//! runs as them and only if they may do what it does.
use crate::catalogue::Step;
use crate::model::{Condition, Draft, Field, Interval, Op, Trigger};
use uuid::Uuid;

pub struct Template {
    pub id: &'static str,
    /// Label key for the picker, never English text.
    pub label: &'static str,
    trigger: Trigger,
    conditions: Vec<Condition>,
    title: &'static str,
    due_in_days: i64,
}

impl Template {
    /// The draft, filled with the project and the person the new task is for.
    pub fn draft(&self, name: &str, project: Uuid, assignee: Uuid) -> Draft {
        Draft {
            name: name.to_string(),
            trigger: self.trigger.clone(),
            conditions: self.conditions.clone(),
            steps: vec![Step::CreateTask {
                project,
                assignee,
                title: self.title.to_string(),
                due_in_days: self.due_in_days,
            }],
        }
    }
}

/// Every template's task is created through the catalogue's one step today. Templates that
/// need messages, invoices or leads are added when those plugins publish their calls.
pub fn all() -> Vec<Template> {
    let event = |kind: &str| Trigger::Event(kind.to_string());
    vec![
        Template {
            id: "chase_overdue_task",
            label: "automation-template-chase-overdue-task",
            trigger: event("task.overdue"),
            conditions: Vec::new(),
            title: "Chase an overdue task",
            due_in_days: 1,
        },
        Template {
            id: "review_completed_task",
            label: "automation-template-review-completed-task",
            trigger: event("task.completed"),
            conditions: Vec::new(),
            title: "Review the finished task",
            due_in_days: 2,
        },
        Template {
            id: "kick_off_new_project",
            label: "automation-template-kick-off-new-project",
            trigger: event("project.created"),
            conditions: Vec::new(),
            title: "Hold the project kick-off",
            due_in_days: 3,
        },
        Template {
            id: "weekly_check_in",
            label: "automation-template-weekly-check-in",
            trigger: Trigger::Schedule(Interval::Weekly),
            conditions: vec![Condition {
                field: Field::Weekday,
                op: Op::Is,
                value: 1,
            }],
            title: "Run the weekly team check-in",
            due_in_days: 0,
        },
        Template {
            id: "month_end_tidy_up",
            label: "automation-template-month-end-tidy-up",
            trigger: Trigger::Schedule(Interval::Monthly),
            conditions: Vec::new(),
            title: "Tidy up the month's open work",
            due_in_days: 5,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_five_valid_templates_that_start_on_listened_kinds() {
        let templates = all();
        assert_eq!(templates.len(), 5);
        let listened = crate::actions::listened_kinds();
        for t in &templates {
            let draft = t.draft("Name", Uuid::from_u128(1), Uuid::from_u128(2));
            draft.validate().unwrap();
            if let Trigger::Event(kind) = &draft.trigger {
                assert!(listened.contains(kind), "{} starts on {kind}", t.id);
            }
        }
    }
}
