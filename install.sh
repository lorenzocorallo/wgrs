#!/bin/sh
# Installs the latest build of wgrs, or updates to it. Everything it does goes through the package manager:
#
#   curl -fsSL https://raw.githubusercontent.com/lorenzocorallo/wgrs/main/install.sh | sh
set -eu

home=https://github.com/lorenzocorallo/wgrs
# Where the packages are. The tests of the packages set it.
release=${WGRS_RELEASE:-$home/releases/download/preview}

say() { printf '\033[1mwgrs:\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31mwgrs:\033[0m %s\n' "$*" >&2; exit 1; }

# as_root CMD...: the package managers ask before they change anything. Our standard input can be this
# script, so they get the terminal, and if there is none, the answer is yes ($yes).
as_root() {
  if [ "$(id -u)" != 0 ]; then set -- sudo "$@"; fi
  if [ -n "$yes" ]; then "$@"; else "$@" </dev/tty; fi
}

download() {
  curl -fsSL --retry 3 --connect-timeout 20 -o "$directory/$1" "$release/$1"
}

# The files of a release are replaced together, but we may get one before that and the other after it.
fetch() {
  download SHA256SUMS && download "$file" &&
    (cd "$directory" && grep " $file\$" SHA256SUMS | sha256sum -c >/dev/null 2>&1)
}

main() {
  [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] ||
    fail "there are only packages for Linux on x86_64, not for $(uname -s) on $(uname -m). To build it yourself: $home"
  [ -r /etc/os-release ] || fail "cannot tell which distribution this is. See $home"
  # shellcheck source=/dev/null
  . /etc/os-release
  if [ -e /run/ostree-booted ]; then
    fail "${PRETTY_NAME:-this system} installs no packages into the running system. See $home"
  fi
  case " ${ID:-} ${ID_LIKE:-} " in
    *' arch '*) format=pkg.tar.zst ;;
    *' debian '* | *' ubuntu '*) format=deb ;;
    *' fedora '*) format=rpm ;;
    *) fail "there is no package for ${PRETTY_NAME:-this distribution}. For all others: $release/wgrs-x86_64.tar.gz" ;;
  esac
  file=wgrs-x86_64.$format

  for command in curl sha256sum; do
    command -v "$command" >/dev/null || fail "$command is missing. Install it and try again."
  done
  if [ "$(id -u)" != 0 ] && ! command -v sudo >/dev/null; then
    fail "sudo is missing. Run this as root."
  fi
  yes=
  if ! (: </dev/tty) 2>/dev/null; then yes=1; fi

  directory=$(mktemp -d)
  trap 'rm -rf "$directory"' EXIT
  trap 'exit 1' HUP INT TERM
  # Only we can write to it, but apt reads packages as a user of its own.
  chmod 755 "$directory"

  say "downloading the package for ${PRETTY_NAME:-$ID}"
  attempt=1
  until fetch; do
    [ "$attempt" -lt 5 ] || fail "the download does not work. Try again later, or see $home/releases"
    say "the download is not complete. A new build may be on its way, trying again in 10 seconds"
    attempt=$((attempt + 1))
    sleep 10
  done

  say "the checksum is right. Installing with the package manager"
  package=$directory/$file
  case $format in
    deb)
      as_root apt-get update -qq || say "the package lists could not be updated, going on with the old ones"
      as_root apt-get install ${yes:+-y} "$package" ||
        fail "apt did not install it, see above. It needs Ubuntu 24.04, Debian 12 or something later."
      ;;
    rpm)
      as_root dnf install ${yes:+-y} "$package" || fail "dnf did not install it, see above."
      ;;
    pkg.tar.zst)
      if [ -e /usr/bin/wgrs ] && ! pacman -Qqo /usr/bin/wgrs >/dev/null 2>&1; then
        fail "wgrs was installed from its source here. Remove that first, your tunnels stay: sudo packaging/install.sh --uninstall"
      fi
      if ! pacman -T vulkan-driver >/dev/null; then
        drivers="usually nvidia-utils, vulkan-intel or vulkan-radeon"
        # Without a question, pacman would take the first one, whatever the graphics card.
        [ -z "$yes" ] || fail "install the Vulkan driver for your graphics card first, $drivers"
        say "pacman will ask for a Vulkan driver. Choose the one for your graphics card: $drivers"
      fi
      as_root pacman -U --needed ${yes:+--noconfirm} "$package" ||
        fail "pacman did not install it, see above. If it cannot find a package, update your system first: sudo pacman -Syu"
      # Without it, wg-quick fails for tunnels with a DNS server. Which one is right depends on the system.
      if ! command -v resolvconf >/dev/null; then
        if systemctl --quiet is-active systemd-resolved.service; then
          say "installing systemd-resolvconf, for tunnels with a DNS setting"
          as_root pacman -S --needed --asdeps ${yes:+--noconfirm} systemd-resolvconf ||
            say "that did not work. Update your system with pacman -Syu and run this again, or only tunnels without a DNS setting connect"
        else
          say "tunnels with a DNS setting also need resolvconf, see $home/blob/main/docs/troubleshooting.md"
        fi
      fi
      ;;
  esac
  say "done. Start wgrs from your launcher, and run this again to update"
}

# The last line, so that nothing runs if the download of this script was cut off.
main
