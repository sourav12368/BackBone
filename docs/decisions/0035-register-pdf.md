# 0035: Render the breach register with Krilla

- Status: Proposed
- Date: 2026-12-20
- Proposed by Codex

## Context

The coding guide specifies Typst as a library. ADR 0003 leaves that choice open. The trials for #70 reported dependency-policy failures for full Typst. PR #236 passed the local dependency gate using Krilla and fonts from typst-assets.

## Decision

Allow Krilla 0.8 with bundled typst-assets fonts for the breach register only. Keep the normal licence and advisory checks. Record the exception in the coding guide upon acceptance. Reconsider the full Typst library before adding other document types. Do not invoke a shell, fetch remote assets or interpret user input as markup.

Use the same company-scoped data and All-scope settings permission as CSV. Apply the current brand palette and translated labels. Bound row count, output size and concurrent renders. Hold the worker permit until blocking work ends even if the request disconnects. Render in memory. Recheck the session, permission and original company before recording one successful export audit and releasing bytes. On failure discard the bytes and omit the success entry. Never log narrative text.

## Consequences

The application owns pagination, wrapping and font coverage. Verify long and multilingual text, empty and oversized registers, inaccessible companies, revocation during rendering, cancellation and audit counts. If checks fail, keep the CSV path and disable PDF delivery. This decision does not approve background exports under #90.
