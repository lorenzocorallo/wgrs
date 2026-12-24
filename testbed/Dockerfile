# Disposable Arch machine used to verify wgrs end to end: systemd as PID 1, polkit, logind,
# WireGuard, a headless Wayland compositor and a tray host. Nothing here touches the host system.
FROM archlinux:latest
RUN pacman -Syu --noconfirm --needed \
      systemd dbus polkit wireguard-tools openresolv iproute2 iputils nftables sudo jq python \
      sway waybar grim wtype mesa vulkan-swrast vulkan-tools fontconfig ttf-dejavu ttf-jetbrains-mono \
      libxkbcommon wayland hicolor-icon-theme shared-mime-info desktop-file-utils \
      xdg-desktop-portal xdg-desktop-portal-gtk namcap base-devel \
 && pacman -Scc --noconfirm
# `tester` is an admin (wheel), `guest` is an ordinary user. Passwords exist only in this image.
RUN useradd -m -G wheel tester && echo 'tester:tester' | chpasswd \
 && useradd -m guest && echo 'guest:guest' | chpasswd \
 && echo '%wheel ALL=(ALL:ALL) ALL' > /etc/sudoers.d/wheel
RUN systemctl mask systemd-networkd.service systemd-resolved.service systemd-udevd.service \
      systemd-networkd-wait-online.service getty@tty1.service console-getty.service \
 && systemctl set-default multi-user.target
STOPSIGNAL SIGRTMIN+3
CMD ["/usr/lib/systemd/systemd"]
