<img src="assets/icon.svg" width="64" height="64" alt="">

# wgrs

A fast WireGuard client for Linux desktops, built with Rust and [GPUI](https://gpui.rs) for Wayland
compositors such as Hyprland.

![The tunnel list and the details of a connected tunnel](docs/images/window.png)

- Connect and disconnect one or several tunnels at once, from the window or from the tray.
- Create and edit tunnels with a syntax check while you type.
- Import `.conf` files, zip archives and backups, or drop them on the window.
- Back up all tunnels into one file, encrypted with a passphrase if you like, and import it on another machine.
- Use the tunnels that are already in `/etc/wireguard`: the setup finds them on the first start.
- No password in daily use, and no part of the window or the tray runs as root.
- No cost at rest: nothing polls, and closing the window leaves only the small tray process.

## Install

On Arch Linux:

```sh
git clone https://github.com/lorenzocorallo/wgrs
cd wgrs/packaging
makepkg -si
```

On other distributions, install `wireguard-tools`, polkit, a Vulkan driver and
[Rust](https://rustup.rs), then:

```sh
cargo build --release --locked
sudo packaging/install.sh             # and `--uninstall` to remove it again
```

Then start `wgrs` from your launcher. The setup guides you through the rest.

Tunnels with a `DNS` setting need `openresolv`, or `systemd-resolvconf` if you use systemd-resolved.

## Hyprland

The tray icon shows up in any bar with a tray, such as Waybar. It starts with `graphical-session.target`,
which Hyprland [reaches by itself](https://wiki.hypr.land/configuring/extra/systemd/). On a compositor that
does not, start `wgrs-tray` from its config.

File dialogs need `xdg-desktop-portal-gtk` or another portal with a file chooser, and password prompts need
a polkit agent such as `hyprpolkitagent`.

On sway, the window does not open after the keyboard you used last was unplugged, until you press a key on
another one. This is a bug in GPUI; Hyprland is not affected.

## Permissions

Tunnels are stored in `/etc/wireguard` and run by `wg-quick@NAME.service`, as without wgrs. A small
service, `wgrsd`, makes the changes. It starts on demand, exits after a minute, and asks polkit about every
call:

| You sit at the computer and | are in the `wheel` group | are not |
|---|---|---|
| Connect and disconnect | allowed | allowed |
| Read and change tunnels | allowed | administrator password |
| Store commands that run as root (`PostUp` and others) | administrator password, every time | administrator password, every time |

Without the last rule, any program you run could become root by storing a tunnel. Refuse a prompt that you
did not cause yourself in the window: some polkit agents, hyprpolkitagent among them, show only the start of
the commands. The window shows them in full before it imports a tunnel.

To decide otherwise, add your own polkit rules for the actions `io.github.lorenzocorallo.wgrs.*`.

## Backups

**Back up all tunnels…** in the **+** menu writes a zip file with one `.conf` per tunnel, which other
WireGuard apps can import too. With a passphrase it is also encrypted with [age](https://age-encryption.org), so
`age -d backup.zip.age > backup.zip` opens it without wgrs. A backup without a passphrase contains your
private keys in plain text. On the other machine, choose **Import…** in the same menu.
**Connect at boot** is a setting of the machine and not part of the file.

## Development

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains the design and its reasons, and
[AGENTS.md](AGENTS.md) lists the commands and rules. Everything that needs root is tested in a disposable
container, see `testbed/testbed help`.

## License

[GPL-3.0-only](LICENSE)
