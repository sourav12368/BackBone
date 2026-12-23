# 0028: Keep the intro video in docs/assets

- Status: Accepted
- Date: 2026-12-14
- Decided by: Proposed by Claude
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

The owner asked for a short introduction video for Backbone, shown at the top of the README. GitHub only plays inline video that is uploaded through its web editor, and a private repo cannot link to a public host. The layout guard allowed only `svg`, `png` and `webp` in `docs/assets/`.

## Decision

Allow `jpg` and `mp4` in `docs/assets/`. The README shows `intro-poster.jpg`, which links to `intro.mp4`. Each file stays under 5 MB. The video is the 21-second intro made with the brag-slim skill. Its screens are drawn with the Backbone logo-kit colours and placeholder people and pay figures, because the product screens do not exist yet.

## Consequences

- One small binary lives in git history. Replacing it adds its size again, so replace it rarely.
- The video carries the working name "Backbone" and the proposed tagline. If the name or colours change, the video must be rebuilt.
- The README link opens the file in GitHub's player; it does not autoplay.
