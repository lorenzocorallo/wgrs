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
             Resident, a few MB.                     │      └───▶ kernel: counters, rules (netlink)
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
| `crates/gui` | `wgrs` | The window and the command line |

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
holds no state that matters: the truth is in the file system, systemd and the kernel. A call that arrives
while it leaves is still answered, but gets only three seconds, because the next instance has to wait. A
tunnel that is not up by then is stopped: `wg-quick@.service` would try forever, and it is the daemon that
gives up after 25 seconds. Only a full tunnel that is going down is waited for, because of the routing rules
(see below).

**The tray is its own process.** A GPU-accelerated window costs hundreds of megabytes of mapped
driver memory and needs a quarter of a second to appear. So the window process exits when the window
closes, and only the small agent stays.

The package starts the agent with every graphical session. It exits at once for users who have not
completed the setup or do not want the icon. Whoever changes the settings tells it with `Reload` on
the session bus.

**The window loads only the drivers it needs.** GPUI starts Vulkan and OpenGL and then draws with one of them.
The other stays in memory, about 20 MB with Mesa. So `wgrs` starts itself once more with the variables that hide
OpenGL and the Vulkan drivers without a GPU. If no window opens like that, it starts with all of them. With
`WGRS_ALL_DRIVERS=1` it does so at once.

**One window per session.** The first `wgrs` owns a name on the session bus. Later ones hand over
their files before they load the GPU driver. A Wayland client cannot raise its window or fetch it from
another workspace, so the first process then moves its content into a new window. Files that arrive
this way are only shown. The button that imports them does not get the focus, because whoever is typing
at that moment must not confirm anything.

**The command line is a part of `wgrs`.** It is another unprivileged caller of the service and leaves before the
toolkit is loaded. It never lets polkit open a prompt, because a script would wait for an answer from a desktop where
nobody is looking. The commands that run through `wgrs run` with the same tunnel share a file lock in the runtime
directory, so that the last one disconnects it. The file says which interfaces, by their index, were made for a command,
and which somebody wants to keep with `wgrs up`. All others belong to the window, the tray or the system, and stay. Every
user has a runtime directory of their own, so users do not notice the commands of each other, and a `sudo wgrs up` while
a command runs does not count.

**No polling at rest.** Processes learn about interfaces coming and going from the kernel
(`wgrs_common::links`). Traffic counters are only read while a window is visible, a tunnel is active,
and somebody is looking at it.

**The window brings its own fonts and colours.** It looks the same on every desktop, and no font of the
system decides whether two commands can be told apart. Green means connected and nothing else, and orange is
the next step. Motion explains or confirms and then ends, so that a window at rest draws nothing. It follows
a desktop that wants less of it.

## Privilege boundary

`wgrsd` treats every caller as hostile. The GUI validates too, but only to give early feedback.

Each call is authorised through polkit for the *calling bus connection*:

| Action | Allows | Active local session | Others |
| --- | --- | --- | --- |
| `…wgrs.status` | list tunnels, counters; no keys, but what the commands of a tunnel printed when it failed at boot | yes | no: these calls run in the background and never prompt |
| `…wgrs.control` | connect, disconnect | yes | administrator password |
| `…wgrs.manage` | read configs with keys, create, edit, delete, autostart | administrators: yes, others: administrator password | administrator password |
| `…wgrs.hooks` | store commands that run as root | administrator password, every time | administrator password, every time |

Administrators are the members of `wheel`, on Debian and Ubuntu of `sudo`.

This is why no password is needed in daily use, and also why there is one exception.
`PreUp`, `PostUp`, `PreDown` and `PostDown` are executed by `wg-quick` as root. If they could be
stored without a password, every program in the session would be root. Editing a tunnel that already
has hooks asks nothing as long as no hook is added, changed or reordered. Renaming it does ask,
because `%i` in a hook expands to the name.

An approval is for the commands in the prompt and no others. The prompt starts with their number and shows
each distinct command once, so that a backup of many tunnels with the same commands fits; if their names do
not, it gives their number. No command is cut: what does not fit on a screen of 1366x768 in polkit-gnome is
refused before any prompt. Nothing in a command can be taken for markup or hide a part of it, and two
different commands never look the same:

- `<`, `>`, `&` and `\` appear as `\x3c`, `\x3e`, `\x26` and `\x5c`, and what is not printable ASCII as an
  escape too. Of several spaces in a row, all but the first appear as `\x20`.
- Every line break is made by the daemon, and the next line is indented. If the agent had to break a line, the
  command would decide where, and could push its end off the screen or make a part of itself look like another
  entry. The lines are short enough for bold text in the usual sans-serif and monospace fonts up to 14 pt.
- A break stands for one space. Only a word that is longer than a line is broken too, and then the line ends
  with `\`.

The last step is up to the password agent. polkit-gnome and `pkttyagent` show the whole text.
hyprpolkitagent 0.2.0 shows at most the first 120 characters, often only the number of commands. The daemon
cannot know which agent runs. So the window shows the commands in full before it imports a tunnel, and a
prompt that appears without having asked for it in the window has to be refused.

A program running in the session of an administrator can therefore read tunnel keys and redirect
traffic, as it can with NetworkManager's defaults, but it cannot become root.

Rules for the daemon:

1. Only configs without parser errors are stored. The parser accepts a small grammar in which every
   line that `wg-quick` could treat as a hook is recognised as one. A test compares it with the real
   `wg-quick`. See `crates/core/src/config.rs`.
2. Names pass `TunnelName` before they touch a path or a unit name.
3. Files are accessed relative to a directory descriptor, without following symlinks, and only regular
   files are accepted. Writes go to a temporary file with mode 0600, are synced and then renamed.
4. A save carries the etag of the version that was edited. If the file changed since, it fails.
5. Messages, lists and files have size limits, and the calls of each user have a memory limit. What exceeds
   it is refused, and beyond 64 refusals in a second not answered at all. The daemon asks polkit and systemd
   over a second bus connection, so nothing that callers send can get in the way of the replies. If it loses
   one of the two, it exits, and the next call starts a new instance. It does not accept file descriptors. A
   flood over many connections can still delay others for some seconds, because the messages queue in the bus.
6. Keys and configs never reach logs, error messages or the `status` calls. What the commands of a tunnel print
   does, but without anything that looks like a key.
7. A prompt only opens when the call carries the "allow interactive authorization" flag.

## Connecting and disconnecting

State is derived, never stored: a tunnel is active when a WireGuard interface with its name is up, no
matter who created it. An interface that exists but is down belongs to an attempt in progress, or somebody set
it down by hand. Connecting then starts from scratch: stop first, then start. Tunnels started with `wg-quick up` in a terminal are shown and can be
disconnected.

`wg-quick@.service` waits forever for a DNS name that does not resolve. The daemon gives up after a
deadline, stops the unit and returns the relevant lines of its log. If the interface did come up, it waits
longer, almost two minutes, because `wg-quick` can have thousands of routes to add. Disconnecting a tunnel cancels an
attempt that is still in progress.

Two configs with a default route cannot come up at the same moment, because `wg-quick` looks for a
free routing table without locking. The daemon serialises those and runs all others in parallel.

They cannot go down at the same moment either. For each of them, `wg-quick` adds a rule that exempts networks
with a route of their own, such as the local one. `wg-quick down` deletes this rule of all tunnels, and so does an
`up` that fails late. So the daemon takes full tunnels down one after the other, and gives the rule back to those
that had it just before. It gives it to no others: some users delete it in a hook, so that nothing can leave past
the tunnel. A tunnel that is coming up at that moment loses its rule too, and gets it back unless it has a `PreUp`
or `PostUp`, which may have deleted it on purpose.

Nothing else is repaired. In that case, after a `wg-quick down` in a terminal, and when the daemon is killed while a
tunnel goes down, the local network stays unreachable until the tunnels that are left are connected again.

An `up` that fails, or a `wg-quick` in a terminal, can still delete a rule just before `wg-quick down` wants to. That
then fails halfway, and the daemon repeats it, including the `PreDown` hooks.

A tunnel that something else failed to start, for example systemd at boot, is listed with the reason from its log
for as long as systemd remembers the failure. Connecting, disconnecting or saving it in wgrs clears that. A
`wg-quick up` in a terminal does not, because systemd does not hear of it.

## Archives

An export is a zip file with one `NAME.conf` per tunnel, which the official WireGuard apps for
Android, iOS, macOS and Windows can import, and the other way round. With a passphrase it is
encrypted with [age](https://age-encryption.org) (`.zip.age`), so it can be opened without wgrs:
`age -d tunnels.zip.age > tunnels.zip`.

## Packages

`packaging/install.sh` has the only list of the installed files, and adapts them to the distribution: Arch
keeps programs of this kind in `/usr/lib`, the others in `/usr/libexec`. On Fedora this decides whether
SELinux lets `wgrsd` leave the domain of systemd. The PKGBUILD calls it, and `packaging/package.sh` makes the
`.deb`, the `.rpm`, the package for Arch and an archive for all others from it. All contain the same binaries,
built on Debian 12, because glibc is compatible with newer versions of itself, but not with older ones.

An installation, upgrade or removal never touches a tunnel, because each is a `wg-quick@` unit of its own. The
service is stopped, and D-Bus starts the new one with the next call. The tray is restarted in the running
sessions.

CI installs, upgrades and removes the packages on every supported distribution (`testbed/test-package`). Then,
for commits on `main`, `packaging/publish.sh` replaces the pre-release `preview` on GitHub, which `install.sh`
downloads from. The version has the number of commits, so a later build is an upgrade.
`testbed/test-daemon BASE PACKAGES` runs the tests of the service against a package.
