# Architecture

wgrs is a WireGuard client for Linux desktops, built for Wayland compositors such as Hyprland.
Three processes, one privilege boundary:

```
 user session                                        │ root
                                                     │
 wgrs        GPUI window. Starts on demand,   ──┐    │
             exits when closed.                 │  D-Bus system bus
                                                ├────┼──▶ wgrsd ──▶ /etc/wireguard/*.conf
 wgrs-tray   StatusNotifierItem and menu.     ──┘    │      │  ──▶ systemd: wg-quick@NAME.service
             Resident, a few MB.                     │      └───▶ kernel: counters over netlink
      │                                              │    polkit decides, per call and caller
      └── kernel: link events (unprivileged)         │
```

| Crate | Output | Purpose |
| --- | --- | --- |
| `crates/core` | library | Tunnel names, strict config parser with diagnostics, keys |
| `crates/common` | library | D-Bus contract, link watcher, user settings |
| `crates/backup` | library | Tunnel archives: zip, optionally encrypted with age |
| `crates/daemon` | `wgrsd` | The only code that runs as root |
| `crates/tray` | `wgrs-tray` | Tray icon and menu |
| `crates/gui` | `wgrs` | The window |

## Decisions

**`/etc/wireguard` is the only store.** wgrs has no database and no private format. Whatever
`wg-quick@.service` can use is a tunnel in wgrs and the other way round. (Names with `=` or `+` work in
`wg-quick`, but not as a unit instance; such files are left alone and not listed.) Which tunnels a user prefers not to
see is a user setting (`hidden`), not a property of the tunnel.

**Tunnels go up and down through `wg-quick@NAME.service`.** `wg-quick` is the reference for routes,
DNS and firewall marks. Running it from systemd's own unit means that the daemon never executes a
shell, a tunnel does not depend on the daemon's lifetime, logs are where administrators expect
them, and connecting at boot is `systemctl enable`.

**The daemon is not resident.** D-Bus activates it, and it exits after a minute without calls. It
holds no state that matters: the truth is in the file system, systemd and the kernel.

**The tray is its own process.** A GPU-accelerated window costs hundreds of megabytes of mapped
driver memory and needs a quarter of a second to appear. So the window process exits when the window
closes, and only the small agent stays.

**No polling at rest.** Processes learn about interfaces coming and going from the kernel
(`wgrs_common::links`). Traffic counters are only read while a window is visible, a tunnel is active,
and somebody is looking at it.

## Privilege boundary

`wgrsd` treats every caller as hostile. The GUI validates too, but only to give early feedback.

Each call is authorised through polkit for the *calling bus connection*:

| Action | Allows | Active local session | Others |
| --- | --- | --- | --- |
| `…wgrs.status` | list tunnels, counters; no secrets | yes | no: these calls run in the background and never prompt |
| `…wgrs.control` | connect, disconnect | yes | administrator password |
| `…wgrs.manage` | read configs with keys, create, edit, delete, autostart | `wheel`: yes, otherwise administrator password | administrator password |
| `…wgrs.hooks` | store commands that run as root | administrator password, every time | administrator password, every time |

This is why no password is needed in daily use, and also why there is one exception.
`PreUp`, `PostUp`, `PreDown` and `PostDown` are executed by `wg-quick` as root. If they could be
stored without a password, every program in the session would be root. Editing a tunnel that already
has hooks asks nothing as long as no hook is added, changed or reordered. Renaming it does ask,
because `%i` in a hook expands to the name.

A program running in the session of a `wheel` user can therefore read tunnel keys and redirect
traffic, as it can with NetworkManager's defaults, but it cannot become root.

Rules for the daemon:

1. Only configs without parser errors are stored. The parser accepts a small grammar in which every
   line that `wg-quick` could treat as a hook is recognised as one. A test compares it with the real
   `wg-quick`. See `crates/core/src/config.rs`.
2. Names pass `TunnelName` before they touch a path or a unit name.
3. Files are accessed relative to a directory descriptor, without following symlinks, and only regular
   files are accepted. Writes go to a temporary file with mode 0600, are synced and then renamed.
4. A save carries the etag of the version that was edited. If the file changed since, it fails.
5. Messages, lists and files have size limits, and no caller can block another one's calls.
6. Secrets never reach logs, error messages or the `status` calls.
7. A prompt only opens when the call carries the "allow interactive authorization" flag.

## Connecting and disconnecting

State is derived, never stored: a tunnel is active when a WireGuard interface with its name is up, no
matter who created it. An interface that exists but is down belongs to an attempt in progress, or somebody set
it down by hand. Connecting then starts from scratch: stop first, then start. Tunnels started with `wg-quick up` in a terminal are shown and can be
disconnected.

`wg-quick@.service` waits forever for a DNS name that does not resolve. The daemon gives up after a
deadline, stops the unit and returns the relevant lines of its log. Disconnecting a tunnel cancels an
attempt that is still in progress.

Two configs with a default route cannot come up at the same moment, because `wg-quick` looks for a
free routing table without locking. The daemon serialises those and runs all others in parallel.

## Archives

An export is a zip file with one `NAME.conf` per tunnel, which the official WireGuard apps for
Android, iOS, macOS and Windows can import, and the other way round. With a passphrase it is
encrypted with [age](https://age-encryption.org) (`.zip.age`), so it can be opened without wgrs:
`age -d tunnels.zip.age > tunnels.zip`.
