---
name: wgrs-working-agreement
description: How the user wants wgrs built - model per role, review loop, signed commits pushed to main, few unit tests
metadata:
  type: feedback
---

For wgrs the user set this process on 2026-12-24: split work into steps; implement with Opus 5.6 (xhigh or high by difficulty); review every step with an independent Mythos 5.2 high, focused on performance and security; confirm findings with Opus 5.6 high, then fix with Opus 5.6; loop until no confirmed findings remain. Independent pieces run in parallel worktrees. Verified work is committed to main, always signed, always pushed, always as Conventional Commits (the user asked for this later the same day and had the existing commits reworded). Unit tests only when strictly needed for difficult behaviour. License GPLv3.

**Why:** the user wants fast delivery with an adversarial check that is not anchored on the author.

**How to apply:** use `delegate_task` with `target.options.effort` for these roles; signing works without a prompt through 1Password (`op-ssh-sign`). Everything needing root goes to `testbed/testbed`, because sudo on the host needs a password. See [[wgrs-design-decisions]].
