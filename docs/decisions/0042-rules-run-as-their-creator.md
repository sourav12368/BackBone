# 0042: Automation rules run as their creator

- Status: Proposed
- Date: 2026-12-22
- Decided by: Claude, for the owner to confirm (an easy choice to change later)

## Context

An automation rule is WHEN an event happens, IF some conditions hold, THEN run actions (M8). The milestone says a rule can only call actions its creator is allowed to call, and a failing rule must not block the others. A rule is saved once and runs many times, by the worker, with no session and no person waiting. Permissions change in between: a creator may be demoted, deactivated or leave.

## Decision

- **Runs as the creator, with today's grants.** The worker asks core for the creator's access through `Access::acting_for_rule(company, creator, capability)`. Only the event worker may ask. Core reads the creator's current grant for that capability, so a creator who lost it, was deactivated, left the company or whose plugin is off is refused and the step writes nothing. The rule never stores a scope.
- **Closed catalogue of actions.** A rule step names an entry of the catalogue in the automation plugin. Each entry names one cross-plugin call from the closed list in `core::calls` (decision 0041) whose caller is `automation`, and the capability the creator must hold. Rules cannot name any other action. The first entry is `create_task`, through `projects.task_create_automated`. Entries for Leads, WhatsApp, Finance and People are added with a core call and a test when those plugins publish the call.
- **Events in through the existing consumer.** Automation lists the event kinds it can trigger on in its manifest `listens`. The worker delivers each as a lease (decision 0032) to one consumer action, which finds the company's enabled rules for that kind. Conditions see only reference facts from the event (kind, subject, revision) and the company-local weekday and hour. Conditions on record fields (a lead's stage, an invoice total) wait until the owning plugin offers a read call.
- **Scheduled rules.** A scheduled rule runs on a daily, weekly or monthly interval. The run row has a unique key of rule and interval (company-local day, ISO week or month), so a second tick in the same interval does nothing.
- **One failure never blocks another.** Each rule runs in its own savepoint. A refusal or error rolls back that rule's writes, records the run as failed with an error code, adds it to the dead-letter list, and the next rule still runs. The delivery is acknowledged: a failing rule is not retried by the queue, because a retry would run the rules that succeeded again; the run key makes that safe anyway.
- **Exactly once.** The run row has a unique key of rule and trigger (event id or interval). Created work uses a key derived from the run, so a retry creates nothing twice.
- **Dry run.** A test shows what each step would do, in plain words, and checks that the creator may do it. It calls no catalogue entry, writes no run, sends nothing.
- **Run history stores codes and references, never values.** The screen turns them into plain words.

## Consequences

Demoting a person silently stops their rules from doing what they no longer may, and the run history says so. Rules created by a person who leaves land in the dead-letter list until an administrator reassigns them (not built yet). The catalogue is a reviewed list, so a new automated effect needs a core call, a decision-light core PR and tests for a foreign company, a lost grant, a switched-off plugin and a retry.
