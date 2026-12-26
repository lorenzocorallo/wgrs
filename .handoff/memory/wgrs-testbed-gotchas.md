---
name: wgrs-testbed-gotchas
description: "Traps in the wgrs testbed container that produce false evidence or break the session (strace, pkill, docker cp, sway, polkit agents, fonts)"
metadata:
  node_type: memory
  type: reference
  originSessionId: ca309787-bc76-43ca-a181-4d11a53cbd9f
  modified: 2026-12-24T19:12:23.114Z
---

Found while reviewing the tray branch on 2026-12-24, in `testbed/testbed` as it was at commit 919282e:

- Root in the container has no CAP_SYS_PTRACE, so `strace -p PID` fails with "Operation not permitted". With stderr discarded this looks like "no system calls". To measure rest, start the process under strace as its own user (`systemd-run --user strace -f -o FILE BINARY`), or compare `voluntary_ctxt_switches` per thread in `/proc/PID/task/*/status` before and after.
- The active local session of `tester` is a `sleep infinity` in the system unit `seat-session`. Killing the sleeps of tester (`pkill sleep`) ends it: polkit then answers "not authorized" and the user manager restarts, which stops sway and waybar. `pkill -f PATTERN` inside `testbed user sh -c '...'` also kills that shell.
- `testbed copy` (docker cp) cannot write into `/tmp` or `/run`, which are tmpfs. Copy to `/usr/local/bin` or a home directory.
- `/usr/bin/sway` has the file capability cap_sys_nice and does not start ("Operation not permitted") until `setcap -r /usr/bin/sway`. Headless: `WLR_BACKENDS=headless WLR_RENDERER=pixman`.
- `graphical-session.target` cannot be started by hand; start a target that has `BindsTo=graphical-session.target`.
- Headless sway has no keyboard until `wtype` creates one, so a window never counts as focused. A second `wgrs` then always moves the window, also when it is in front, and RSS grows once by about 35 MB (a plateau, not a leak).
- Password prompts can be tested without a desktop agent: run `pkttyagent --process PID_OF_WGRS` on a pty and answer with the password of `tester`.
- Restarting `polkit` drops the registration of a running password agent. polkit-gnome, hyprpolkitagent: restart them too, or every prompt fails.
- GTK 3 on Wayland ignores `~/.config/gtk-3.0/settings.ini`. To test other fonts: `GSETTINGS_BACKEND=keyfile` and `~/.config/glib-2.0/settings/keyfile` with `[org/gnome/desktop/interface]` `font-name='...'`.
- hyprpolkitagent needs linux-dmabuf, so a GPU: a container with `--device /dev/dri/renderD128` and the `/dev/nvidia*` nodes, `WLR_RENDERER=gles2`, and `nvidia-utils` in exactly the version of the loaded kernel module (`/proc/driver/nvidia/version`; old packages are in the host's pacman cache). A headless seat has no pointer: `swaymsg seat - cursor` succeeds without effect, a wlr-virtual-pointer client works.
- To put a D-Bus call into the moment in which a service leaves, freeze the system `dbus-broker` (SIGSTOP), not the service. After SIGCONT it handles what came last first.

Process rules are in [[wgrs-working-agreement]].

Found while re-reviewing the daemon branch on 2026-12-24:

- `wtype -k Return`, `-k BackSpace`, `-k Tab` and a newline on stdin do not reach polkit-gnome (GTK 3) in headless sway; only characters do. To approve a prompt, send the same call under `pkttyagent` on a pty; use polkit-gnome only for the screenshot.
- Failed or cancelled prompts count for faillock: after three, polkit-gnome shows "10 minutes left to unlock" and refuses the right password. Run `faillock --user tester --reset` before each prompt.
- GTK takes its font from gsettings (`Adwaita Sans 11`), not from `fc-match sans` (DejaVu Sans). The two have different glyph widths, so check prompt layouts with both.
- A GtkLabel breaks lines by Unicode rules, not at every space: no break before `; / ! ) }` even after spaces, none after `( [ {`. A long run without a break makes the polkit-gnome window wider than the screen.

Found while fixing the daemon branch on 2026-12-25:

- To cut one of several bus connections of a service: `pidfd_getfd` fails (no CAP_SYS_PTRACE). Bind a small proxy socket over `/run/dbus/system_bus_socket` with a drop-in (`BindPaths=`) and close the connection there.
- systemd sends SIGTERM to a `Type=dbus` service as soon as its bus name is gone, unless it has sent `STOPPING=1`. So cleanup after the loss of the connection that owns the name may not run.
- In the container `*.invalid` fails at once, so `wg-quick@` does not retry. For a connect that hangs, use `PreUp = sleep 60` or `nameserver 192.0.2.1` in `/etc/resolv.conf`.
- `until_true test "$(cmd)" = x` in `testbed/test-daemon` evaluates `$(cmd)` only once; use `until_true sh -c '...'`.
- GtkLabel with `max-width-chars=70` allows `70 * max(char, digit width)` of the normal font: 630 px for most fonts at 11 pt, 560 px for Noto Sans. DejaVu Sans has the widest bold letters, Noto Sans the highest lines.
