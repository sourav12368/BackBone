# 0020: Validate brand kits at startup

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

A client must be able to change its identity without rebuilding the binary. Invalid colour combinations or unsafe overrides can make the interface inaccessible.

## Decision

Use the same loader at startup and in the brand check command. Accept only six-digit hex colour tokens and predefined CSS properties. Require [text contrast](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html) of at least 4.5 to 1 and [control contrast](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html) of at least 3 to 1 against adjacent backgrounds.

Allow plain text overrides of known static navigation labels up to 40 grapheme clusters. Keep variable-bearing Fluent messages in the dictionary. Accept only local PNG logos up to 512 KiB and 2048 by 512 pixels. Check dimensions before decoding and re-encode pixels without metadata.

## Consequences

A kit change needs a restart. Missing logos use a text identity. External logo and font URLs are unsupported. Render labels as escaped text.
