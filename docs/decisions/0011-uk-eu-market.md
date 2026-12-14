# 0011: Sell to UK and EU companies

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner

## Context

The owner chose the UK and EU as Backbone's market for companies of 50 to 200 staff.

## Decision

GDPR and UK GDPR are the governing rules. Installs are hosted in UK or EU data centres. English (en-GB) first, then German, French, Spanish and Dutch. Invoices support VAT, reverse charge and several currencies, with structured e-invoicing planned. How payroll works and whether the name is kept are still open (see [BUILD.md](../BUILD.md#open-decisions-build-so-either-answer-works)).

## Consequences

Privacy tools (export, erasure, consent, retention) are core features. Money and labels are locale-aware from the start. D'Shinez's own install can stay on its existing server.
