# Automation plugin

Rules are WHEN (an event, or an interval) / IF (conditions) / THEN (steps), built from selections. Decision 0042 explains why a rule runs as the person who last saved it, with that person's grants as they are at run time.

## Tables (`migrations/automation/0001_rules.sql`)

- `automation_rule`: one rule. `created_by` is the person it runs as. Exactly one of `trigger_event` and `trigger_schedule`. `conditions` and `steps` hold selections only.
- `automation_run`: one execution. Unique on `(rule_id, trigger_key)`, where the key is the event id or the interval (`2026-12-22`, `2026-W52`, `2026-12`), so a rule runs once per trigger. `outcome` is a list of `{action, outcome}` codes. No titles, names or values.
- `automation_dead_letter`: one row per failed run, with the error code. Dismissing it hides it; the run stays in the history.

The app role may read and write these, never delete them (`deploy/init-app.sh`).

## Actions

| Action | Authority | Does |
| --- | --- | --- |
| `automation.rule_save` | session, `automation.edit` | Create or change a rule. Refused unless the saver may do every step now. The saver becomes the person it runs as. Event `rule.changed`. |
| `automation.rule_switch` | session, `automation.edit` | Turn a rule on or off. Event `rule.changed`. |
| `automation.rule_test` | session, `automation.edit` | Dry run: lists each step and whether the tester may do it. Calls nothing, writes no run, sends nothing. |
| `automation.dead_letter_dismiss` | session, `automation.edit` | Mark a dead letter as looked at. |
| `automation.rules_run` | event consumer | Run the company's enabled rules for one delivered event. One receipt per event, so a second delivery does nothing. |
| `automation.rule_run_scheduled` | event worker | Run one scheduled rule if its interval has not run. `scheduled::run_due` calls it every minute for every enabled scheduled rule. |

Edit and switch need the saver to cover the rule's current owner (`own`, `team` or `all`). Reads (`queries::list_rules`, `run_history`, `dead_letters`) need `automation.view` and show only rules whose owner the reader's scope covers.

## Running a rule

Each rule runs in its own savepoint. For each step the runner asks core for the owner's access to the step's capability (`Access::acting_for_rule`) and invokes the step's cross-plugin call. A refusal or error rolls back that rule's writes, marks the run failed with a code, adds a dead letter, and the next rule still runs. Conditions are judged first: a rule whose conditions do not hold leaves no run, so a scheduled rule can still run later in the same interval.

A rule may not start on an event its own steps write (`task.created` for `create_task`).

## Loops and bursts
- A rule may not listen for what its own steps write (checked on the draft).
- Saving or switching on a rule is refused with a conflict when, together with the company's other enabled rules, it would close a circle: A writes what B listens for and B writes what A listens for, through any number of rules (`guard::closes_a_loop`, run after the write in the same transaction). Rules on a timer are never heard by other rules.
- At most 120 rule runs per company in any minute (`guard::RUNS_PER_MINUTE`). A run past the cap writes nothing and is recorded as failed with the code `rate_limited`, so it shows under rules that did not finish. Easy to change: one constant.

## Catalogue

| Step | Call | Needs |
| --- | --- | --- |
| `create_task` | `projects.task_create_automated` | `projects.edit` for the owner, who must work on the project and cover the assignee |
| `set_lead_follow_up` | `leads.followup_set_automated` | `leads.edit` for the owner, an open lead their scope covers; only on a rule that starts on `lead.created`, `lead.stage_changed`, `followup.due` or `followup.missed`, because it acts on the lead the event is about |
| `queue_invoice_reminder` | `finance.reminder_queue` | `finance.edit` for the owner; only on a rule that starts on `invoice.issued` or `invoice.overdue`, because it acts on the invoice the event is about. Finance decides whether a reminder is due: not overdue, too soon (7 days) and past the cap (3) are normal answers that finish the step without sending |

In the rule form each step row has a kind: create a task (project, title, days), set the lead's follow-up (days only) or email a payment reminder (nothing else). Templates build task steps only.

## Templates

`templates::all()` returns five starting drafts: chase an overdue task, review a completed task, kick off a new project (events) and a Monday check-in, a month-end tidy-up (schedules). The person fills in project and assignee, saves, and the rule runs as them.

## What waits on other milestones

- More Leads steps (stage move, reassign), WhatsApp (send an approved template to an opted-in number) and People (notify a manager): each needs the owning plugin to publish a call in `core::calls` and a catalogue entry.
- Conditions on other record fields (task priority) need a read call from the owning plugin. On rules that start on `invoice.issued` or `invoice.overdue` a condition may look at the amount the invoice still owes, in the smallest currency unit, read through `finance.invoice_summary` as the creator (same failure rule as the lead stage). Conditions see the weekday and hour in company time, and, on rules that start on a lead event, the kind of stage the lead is in (open, won or lost, read through `leads.lead_stage_kind` as the rule's creator when the rule runs, with is / is not only). A rule that cannot read it fails and is listed under rules that did not finish; it is not skipped. Reading kinds only, not stage names, is a choice that is easy to extend.
- Triggers on `invoice.*`, `employee.joined` and the like are accepted and delivered, but nothing publishes them yet.
- `rule.run_finished` is declared but not written: a worker-authority event has no company, so it cannot be delivered. It needs a company-bound payload variant in core.
- Steps other than "create a task", and conditions on anything but weekday and hour (see above). The editor has three condition rows and three step rows; a repeating-rows field kind in `core::screens` is not needed.
- Reassigning rules of a person who left.

## Screens

Run history only shows rules belonging to the same company as the run. The failed-run list, count and dismissal also require the entry to match both the run and its rule. Inconsistent references are excluded before pagination.

`crates/app/src/automation.rs` (in the app crate because the project choice comes from Projects): `/app/automation` (rules), `new` (add from a starting rule), `rule/<id>` (on or off), `history` and `dead` / `dead/<id>` (mark as seen). Forms post to `rule_from_template`, `rule_switch` and `dead_dismiss`, which run the plugin's own actions as the signed-in person. Tested with the real Projects call in `crates/app/src/automation_tests.rs`.

`build` and `edit/<id>` is the rule editor: a name, when it starts (an event or an interval), up to three conditions (weekday or hour, a comparison and a number) and up to three create-a-task rows (project, title, days until due; the tasks are for the person saving). Rows are fixed numbered slots (`c1_field`, `s1_title` and so on). An empty slot is skipped and a half-filled one is refused, an unknown field is refused, and saving runs `automation.rule_save`, so the saver must be allowed to do every step and becomes the person the rule runs as.
