---
name: wgrs-design-decisions
description: Why wgrs is split into GUI, tray agent and root daemon, and measured numbers behind it
metadata:
  type: project
---

Measured on the user's machine (RTX 5070 Ti, Hyprland 0.57 with Lua config) on 2026-12-24: a minimal GPUI window maps in about 265 ms and holds about 340 MB RSS (mostly NVIDIA driver mappings), so the window process exits on close and a separate small `wgrs-tray` stays resident.

**Why:** the user asked for "ultra performance" plus a tray icon.

**How to apply:** do not merge tray and GUI into one process. Rationale and the polkit model are in the repo at `docs/ARCHITECTURE.md`. Process rules: [[wgrs-working-agreement]].

Decided on 2026-12-25 after the acceptance test, do not reopen without a new reason:
- Connecting several tunnels stays one call with one answer. One call per tunnel would show each result sooner, but
  can mean one password prompt per tunnel for remote sessions; the wait is limited to 25 s.
- Hidden tunnels stay hidden while connected, because people hide the ones that are always up. The footer and the
  settings mention them.
- No `MimeType`: `.conf` is plain text, wgrs would offer itself for every text file.
- `wg-quick down` deletes the `suppress_prefixlength 0` rule of all full tunnels; the daemon has to repair that.
