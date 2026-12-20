# 0039: Plugin screens as a declared model

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Claude, awaiting owner

## Context

Plugins provide their own screens (docs/PLUGINS.md), but plugin crates depend only on core, and the web crate renders every page. The plugin page today is a placeholder. The #137, #138 and #139 screens need somewhere to live without giving plugins a web or Leptos dependency, and without letting them bypass the brand kit, glossary or CSRF checks.

## Decision

Core defines a small closed `Screen` model: a title key, optional notice, and a list of blocks (`Heading`, `Text`, `Table`, `List`, `Form`, `Calendar`, `Board`). Every label is a glossary key, never free text; data cells are plain strings. A plugin exposes `screens(ctx, path) -> Result<Screen, ActionError>` that reads through its own authorised queries. The app crate registers each plugin's function in a `ScreenRegistry` passed to `web::router`.

The web crate renders the model with the existing shell, theme and Fluent keys. Forms and the board post to `POST /app/{id}/do/{action}`. The registry maps `{action}` to a plugin function that deserialises a form body and calls `run::<A>` with the caller's session. The same same-origin check as other forms applies. `Board` is rendered as plain forms that work without script; a small island adds drag and drop and posts the same request with `fetch`, then updates the card in place.

Unknown plugin, switched off plugin or missing capability return the same page as today. Plugins never emit HTML.

## Consequences

Screens are less free-form than hand-written pages, which keeps brand, translation and accessibility in one place. Adding a block type is a core and web change. Test each block's rendering, a refused action, a foreign company, and the board without script.
