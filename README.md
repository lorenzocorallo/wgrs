<p align="center">
  <img src="assets/icon.svg" width="80" height="80" alt="">
</p>

<h1 align="center">wgrs</h1>

<p align="center">The WireGuard app that Linux desktops were missing.</p>

<p align="center">
  <a href="#install"><strong>Install</strong></a> ·
  <a href="https://github.com/lorenzocorallo/wgrs/releases/tag/preview">Download</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="https://github.com/lorenzocorallo/wgrs/issues">Issues</a>
</p>

<p align="center">
  <img src="docs/images/window.png" width="100%" alt="The list of tunnels, and the live traffic of a connected one">
</p>

wgrs turns your WireGuard tunnels on and off, from a window or from the tray. It finds the tunnels you already have
in `/etc/wireguard`, and if you remove it, they keep working as before.

> [!NOTE]
> wgrs is young. Every change that passes the tests is published as a preview, so expect frequent updates.

## What you get

- **One switch per tunnel.** Turn on one or several at once, from the window, the keyboard, or the tray.
- **No password every time.** You enter it only when a tunnel wants to run its own commands as root.
- **Your tunnels, found.** The setup lists what is already on your computer. Drop `.conf` files or a zip on the
  window to add more.
- **An editor that helps.** It checks the config while you type and says what is wrong, and where.
- **Easy to move.** Back up all tunnels into one encrypted file, and import it on the next computer.
- **Ready for scripts and agents.** `wgrs run office ssh build.office.lan` connects a tunnel for as long as a
  [command](docs/command-line.md) needs it.
- **Light.** Close the window and only the tray icon stays, with about 4 MB of memory and no work to do.
- **Open.** Free software under the GPL. The part that runs as root is small and [documented](docs/ARCHITECTURE.md).

## Install

On Ubuntu, Debian, Fedora, Arch Linux, and distributions based on them:

```sh
curl -fsSL https://raw.githubusercontent.com/lorenzocorallo/wgrs/main/install.sh | sh
```

Then open **wgrs** from your launcher. Run the same command again to update.

<details>
<summary>Install by hand</summary>

Take the package of the [latest preview](https://github.com/lorenzocorallo/wgrs/releases/tag/preview).

**Ubuntu 24.04 or later, Debian 12 or later**

```sh
curl -fLO https://github.com/lorenzocorallo/wgrs/releases/download/preview/wgrs-x86_64.deb
sudo apt install ./wgrs-x86_64.deb
```

**Fedora 44 or later**

```sh
sudo dnf install https://github.com/lorenzocorallo/wgrs/releases/download/preview/wgrs-x86_64.rpm
```

**Arch Linux**

```sh
curl -fLO https://github.com/lorenzocorallo/wgrs/releases/download/preview/wgrs-x86_64.pkg.tar.zst
sudo pacman -U wgrs-x86_64.pkg.tar.zst
```

**Other distributions with systemd**

Unpack `wgrs-x86_64.tar.gz` and run `sudo packaging/install.sh` in it.

To remove wgrs, remove the package `wgrs`. Your tunnels stay where they are, and connected ones stay connected.

</details>

On Hyprland or sway, look at [Desktops](docs/desktops.md) for the tray icon and password prompts.

## Documentation

- [Desktops](docs/desktops.md)
- [Command line](docs/command-line.md)
- [Permissions](docs/permissions.md)
- [Backups](docs/backups.md)
- [Troubleshooting](docs/troubleshooting.md)
- [Architecture](docs/ARCHITECTURE.md)

## Build it yourself

You need [Rust](https://rustup.rs) and the development files of fontconfig, freetype and libxkbcommon.

```sh
git clone https://github.com/lorenzocorallo/wgrs && cd wgrs
cargo build --release
sudo packaging/install.sh
```

[AGENTS.md](AGENTS.md) has the rules and the commands for working on the code.

## License

[GPL-3.0-only](LICENSE). The bundled fonts are made from Geist and Commit Mono and are under the
[SIL Open Font License](assets/fonts/OFL.txt).

WireGuard is a registered trademark of Jason A. Donenfeld. wgrs is not affiliated with the WireGuard project.
