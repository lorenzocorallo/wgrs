---
name: wgrs-acceptance-rig
description: "How to click and type like a user in a headless container, and how to run real Hyprland nested on the GPU; traps of the rig"
metadata:
  type: reference
---

Built for the acceptance test of commit cdff102 on 2026-12-25. The scripts are in the worktree `t3-79000822-ec099553742ad434/target/accept/` (`bin/wlinput`, `bin/start-hypr`, `bin/start-time`, `bin/rest`, `etc/parent.config`, `shim/xdg6.c`, `m` as the driver); they are git-ignored, so copy them before that worktree is deleted.

**Input.** One long-lived client written with `python-pywayland` holds a `zwlr_virtual_pointer_v1` and a `zwp_virtual_keyboard_v1` with a full `us` keymap (from `python-xkbcommon`), and takes commands over a socket. Because the keyboard stays, windows really have the focus, Enter reaches polkit-gnome, shortcuts and drag and drop from Thunar work. That is better than `wtype` (see [[wgrs-testbed-gotchas]], [[gpui-keymap-crash]]). The output of `pywayland.scanner` needs an empty `__init__.py`.

**Hyprland 0.57 nested in headless sway on the GPU.** Container with `--device /dev/dri/renderD128` (no card node) and the `/dev/nvidia*` nodes, the matching `nvidia-utils`, sway with `WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_RENDER_DRM_DEVICE=/dev/dri/renderD128 --unsupported-gpu`, and `exec start-hyprland` in its config. It dies with "invalid version for global xdg_wm_base: expected at most 5, got 6", because sway offers 5 and aquamarine wants 6. An `LD_PRELOAD` for the outer sway that wraps `wlr_xdg_shell_create(display, version)` and passes 6 is enough; unset it for Hyprland. Then the default `/usr/share/hypr/hyprland.lua`, `graphical-session.target`, hyprpolkitagent, waybar's tray and the portals work. Reload with `hyprctl reload` after `docker cp` (it sees the file missing for a moment).

**Traps.**
- `wl-copy` started from `systemd-run --wait` dies with the unit, and the clipboard is empty. Run `wl-copy --foreground` in a unit of its own.
- After a logout wait more than 10 s before the next login. Until then the user manager and `graphical-session.target` survive, and what starts with the session (the tray) does not start again.
- After `docker restart`, Docker rewrites `/etc/resolv.conf`; openresolv then reports a signature mismatch and tunnels with `DNS =` fail at boot. That is the container, not wgrs. `resolvconf -u` repairs it.
- For a connect that hangs: `iptables -A OUTPUT -p udp --dport 53 -j DROP`.
- Start times are only valid while nobody else builds: the same start took 230 ms and 850 ms.
- Always check in the loop itself that the clicks did something (`wg show interfaces`), not only the end state.
