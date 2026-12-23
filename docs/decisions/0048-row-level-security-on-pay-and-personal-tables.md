# 0048: Row-level security on pay and personal tables

- Status: Accepted
- Date: 2026-12-23
- Proposed by Claude, at the coordinator's request; accepted by the owner on 2026-12-23

## Context

SECURITY.md promises PostgreSQL row-level security (RLS) on pay and personal tables. No
migration had any. Those tables were protected by column-level grants to the `app` role and by
the action layer. A query that forgot its company filter would have returned every company's
rows.

## Decision

- Each pay table and each people table has `ENABLE ROW LEVEL SECURITY` and
  one policy, `company_rows`, that allows a row only when `company_id` equals the transaction
  setting `app.company`. With nothing set, no row is visible and no write is allowed.
- `core::actions` sets `app.company` with `set_config(..., true)` (this transaction only) right
  after it resolves who is acting: in `authorize_read` and in `dispatch`. The company is the
  acting person's company, or the delivery lease's company for an event consumer.
- The owner role that runs migrations and backups is not subject to the policies. The `app`
  role is not the owner and has no `BYPASSRLS`, so it is.
- Paths that open a transaction without authorising see no pay rows. That fails closed.

## Consequences

- A missing company filter in a query no longer leaks another company's pay data.
- Tests that run as the superuser do not exercise the policies. The app-role tests do, and
  `row_security_hides_pay_rows_from_other_companies_and_unbound_sessions` checks the policy.
- This is a second layer. The capability and scope checks stay the first.
- Single-company installs gain no new visibility rules, only the safety net.
- The people tables (employee, attendance, leave types, holidays, balances, requests,
  approval links, documents) are covered the same way. People has no event listeners, and its
  approval links are decided inside a signed-in session, so every path binds the company.
