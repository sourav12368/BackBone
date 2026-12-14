# 0008: Add WhatsApp (official API) and invoicing plugins

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner

## Context

Owners want daily, weekly and monthly summaries on WhatsApp, sales teams message leads there, and clients need invoices.

## Decision

Add a `whatsapp` plugin on the official WhatsApp Business API and a `finance` plugin for estimates and invoices.

## Consequences

WhatsApp messages only go to people who opted in, with consent recorded. Bulk messages to scraped numbers are not allowed, because they get numbers banned.
