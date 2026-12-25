# Desktops

wgrs needs a Wayland desktop. Three things come from the desktop itself: a place for the tray icon, a file dialog, and
a window that asks for passwords.

## GNOME (Fedora, Debian)

GNOME shows no tray icons by itself. Install the extension
[AppIndicator and KStatusNotifierItem Support](https://extensions.gnome.org/extension/615/appindicator-support/) and log
in again. Without it everything else works; open wgrs from the overview.

Ubuntu comes with this extension.

## KDE Plasma

Nothing to do.

## Hyprland

You need three things that a full desktop brings along. On Arch Linux:

```sh
sudo pacman -S --needed waybar hyprpolkitagent xdg-desktop-portal-gtk
```

- **Tray icon:** any bar with a tray, such as Waybar. The icon starts together with Hyprland.
- **Password prompts:** hyprpolkitagent, or another polkit agent. This starts it now and at every login:
  `systemctl --user enable --now hyprpolkitagent`.
- **File dialogs:** `xdg-desktop-portal-gtk`. The portal of Hyprland has none.

## sway and other compositors

The same three things as for Hyprland. If the tray icon does not appear, your compositor does not start the systemd
target `graphical-session.target`. Then add `exec wgrs-tray` to its config.

On sway the window sometimes does not open after you unplug the keyboard that you used last. Press a key on another
keyboard and start wgrs again. The fault is in the toolkit that draws the window.
