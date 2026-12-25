#!/bin/bash
# Installs the result of `cargo build --release`, or removes it again. See --help.
set -euo pipefail

usage() {
  cat <<EOF
Usage: [DESTDIR=DIR] packaging/install.sh [--uninstall]

Installs wgrs below DESTDIR, or into the running system if it is empty. Build it first:
cargo build --release --locked
Tunnels in /etc/wireguard and user settings are never touched.
EOF
}

# Both are relative to where the caller is, as in cargo and make. That is about to change.
root=${DESTDIR:+$(realpath -m -- "$DESTDIR")}
root=${root%/}
target=${CARGO_TARGET_DIR:+$(realpath -m -- "$CARGO_TARGET_DIR")}
target=${target:-target}/release
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# A package is built somewhere else, so it says for whom: WGRS_DISTRO=arch, debian or fedora.
distro=${WGRS_DISTRO:-$(. /etc/os-release && echo "$ID ${ID_LIKE:-}")}
# SELinux gives a service its own domain if it is in /usr/libexec, but not in /usr/lib. Arch has no
# /usr/libexec. The group is the one that polkit asks for a password, and gets some rights without one.
libexec=/usr/libexec admins=wheel
case $distro in
  *arch*) libexec=/usr/lib ;;
  *debian* | *ubuntu*) admins=sudo ;;
esac

id=io.github.lorenzocorallo
units=/usr/lib/systemd
icons=/usr/share/icons/hicolor
# MODE SOURCE DESTINATION
files=(
  755 "$target/wgrs"      /usr/bin/wgrs
  755 "$target/wgrs-tray" /usr/bin/wgrs-tray
  755 "$target/wgrsd"     "$libexec/wgrs/wgrsd"

  644 packaging/system/wgrsd.service       "$units/system/wgrsd.service"
  644 "packaging/system/$id.Wgrs1.service" "/usr/share/dbus-1/system-services/$id.Wgrs1.service"
  644 "packaging/system/$id.Wgrs1.conf"    "/usr/share/dbus-1/system.d/$id.Wgrs1.conf"
  644 "packaging/system/$id.wgrs.policy"   "/usr/share/polkit-1/actions/$id.wgrs.policy"
  644 "packaging/system/$id.wgrs.rules"    "/usr/share/polkit-1/rules.d/$id.wgrs.rules"

  644 packaging/user/wgrs-tray.service  "$units/user/wgrs-tray.service"
  644 "packaging/user/$id.wgrs.desktop" "/usr/share/applications/$id.wgrs.desktop"
  644 assets/icon.svg                   "$icons/scalable/apps/$id.wgrs.svg"
  644 assets/icon-symbolic.svg          "$icons/symbolic/apps/$id.wgrs-symbolic.svg"
  644 LICENSE                           /usr/share/licenses/wgrs/LICENSE
  644 assets/fonts/OFL.txt              /usr/share/licenses/wgrs/OFL.txt
)
# Starts the tray with every graphical session. It exits at once for users who do not want it.
wants=$units/user/graphical-session.target.wants

case ${1:-} in
  '')
    for ((i = 0; i < ${#files[@]}; i += 3)); do
      install -Dm"${files[i]}" -- "${files[i + 1]}" "$root${files[i + 2]}"
    done
    sed -i "s|/usr/lib/wgrs/|$libexec/wgrs/|" -- "$root$units/system/wgrsd.service"
    sed -i "s|\"wheel\"|\"$admins\"|" -- "$root/usr/share/polkit-1/rules.d/$id.wgrs.rules"
    install -dm755 -- "$root$wants"
    ln -sfn ../wgrs-tray.service "$root$wants/wgrs-tray.service"
    ;;
  --uninstall)
    for ((i = 0; i < ${#files[@]}; i += 3)); do
      rm -f -- "$root${files[i + 2]}"
    done
    rm -f -- "$root$wants/wgrs-tray.service"
    for directory in "$libexec/wgrs" /usr/share/licenses/wgrs "$wants"; do
      # Other packages may use the last one too.
      rmdir -- "$root$directory" 2>/dev/null || true
    done
    ;;
  -h|--help) usage; exit ;;
  *) usage >&2; exit 2 ;;
esac

# What a package manager does in its hooks. The daemon exits by itself when it is idle.
if [[ -z $root ]]; then
  systemctl daemon-reload
  systemctl reload dbus.service
  if type -p gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -qtf "$icons"
  fi
fi
