# 0009: Tailwind and daisyUI 5, one theme per brand

- Status: Accepted
- Date: 2026-12-14
- Decided by: Proposed by Claude, awaiting owner
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

White-label means every client needs its own colours and fonts without code changes, and screens are server-rendered.

## Decision

Use Tailwind CSS with daisyUI 5 components. Each brand kit is built into a daisyUI theme (CSS variables).

## Consequences

Rebranding is a theme swap. A `brand check` command validates contrast and sizes.
