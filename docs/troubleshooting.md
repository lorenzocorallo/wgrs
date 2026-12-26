# Troubleshooting

## A tunnel does not connect

wgrs shows the reason next to the tunnel. The complete log of a tunnel named `home` is here:

```sh
journalctl -u wg-quick@home
```

If the server has a name instead of an address, that name has to be found before the tunnel is up. wgrs gives up after
25 seconds.

## It is connected, but nothing answers

Look at **Last handshake** in the window. If it says "Never", the server did not accept the connection or cannot be
reached: compare the keys on both sides, the address and the port. If there is a recent handshake, the tunnel works and
**Allowed IPs** or the firewall of the server is the next place to look.

## A tunnel with a `DNS` setting does not connect

Open **Settings**, then **DNS for tunnels**. wgrs looks at your system and shows the commands that are missing. The rest
of this section explains them.

Such a tunnel needs the program `resolvconf`. Ubuntu, Debian and Fedora install it together with wgrs. On Arch Linux you
choose between two.

**With systemd-resolved**, the simplest way:

```sh
sudo pacman -S systemd-resolvconf
sudo systemctl enable --now systemd-resolved
sudo ln -sf ../run/systemd/resolve/stub-resolv.conf /etc/resolv.conf
sudo systemctl restart NetworkManager   # if you use it
```

**With openresolv**, if you do not want systemd-resolved. NetworkManager has to use it, too, or another program manages
`/etc/resolv.conf` and the tunnel does not connect. If a tunnel already failed because of that, put its name in place of
`home`. Without that command, the last one switches to the DNS servers of the tunnel, although it is down:

```sh
sudo pacman -S openresolv
printf '[main]\nrc-manager=resolvconf\n' | sudo tee /etc/NetworkManager/conf.d/resolvconf.conf
sudo resolvconf -f -d home   # may report a "signature mismatch" once more
sudo systemctl restart NetworkManager
sudo resolvconf -u
```

## A command in `PostUp` fails with "Permission denied"

Fedora and Ubuntu restrict what the commands of a tunnel may do, also without wgrs. On Fedora,
`sudo ausearch -m avc -ts recent` shows what was refused, on Ubuntu `sudo journalctl -k --grep=DENIED`.

## The window does not open

Start `wgrs` in a terminal and read what it says. wgrs draws with Vulkan, so a driver for your graphics card has to be
installed: `mesa-vulkan-drivers` on Ubuntu, Debian and Fedora; on Arch Linux `vulkan-radeon`, `vulkan-intel` or
`nvidia-utils`.

## Report a problem

Open an [issue](https://github.com/lorenzocorallo/wgrs/issues) with the output of `wgrs --version`, your distribution
and desktop, and what you did. Never post a config: it contains your private key.
