# 0003: Rust with Axum, Leptos and PostgreSQL

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner (approved)

## Context

The owner wants a fast, safe stack that runs well on any internet-connected device, including cheap phones.

## Decision

Server in Rust (Axum on Tokio), screens server-rendered with Leptos, data in PostgreSQL with SQLx. Supporting choices (Caddy, Docker Compose, Typst, the in-process job queue) are proposals in [ARCHITECTURE.md](../ARCHITECTURE.md) until their own decision record is accepted.

## Consequences

One binary per install, small pages, checked queries. Fewer ready-made admin components than PHP or JavaScript stacks, so the action layer and screens are built by us.
