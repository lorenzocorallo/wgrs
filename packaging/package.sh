#!/bin/bash
# Makes the packages for all distributions, and an archive for others, from the result of
# `WGRS_VERSION=$(packaging/version) cargo build --release --locked` and
# `cargo about generate --locked --fail packaging/licenses.hbs -o target/release/third-party.txt`.
# Needs nfpm and binutils. Usage: packaging/package.sh DIRECTORY
set -euo pipefail

mkdir -p -- "$1"
output=$(realpath -- "$1")
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:+$(realpath -- "$CARGO_TARGET_DIR")}
cd "$(dirname "${BASH_SOURCE[0]}")/.."
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
binaries=("$CARGO_TARGET_DIR"/release/{wgrs,wgrs-tray,wgrsd})
licenses=$CARGO_TARGET_DIR/release/third-party.txt

version=${WGRS_VERSION:-$(packaging/version)}
# The packages do not depend on when they are made.
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
# The binaries run with the glibc that they were built against and with later ones.
GLIBC=$(objdump -T "${binaries[@]}" | grep -o 'GLIBC_2\.[0-9]*' | sort -Vu | tail -n1 | cut -d_ -f2)
export SOURCE_DATE_EPOCH GLIBC STAGE VERSION

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

for package in debian:deb fedora:rpm arch:archlinux; do
  distro=${package%:*} format=${package#*:}
  STAGE=$work/$distro
  WGRS_DISTRO=$distro DESTDIR=$STAGE packaging/install.sh
  install -Dm644 -t "$STAGE/usr/share/licenses/wgrs" -- "$licenses"
  find "$STAGE" -exec touch --no-dereference --date="@$SOURCE_DATE_EPOCH" -- {} +
  # Of a version with `~`, dpkg and rpm know that it comes before the release. pacman has no such thing.
  VERSION=$version extension=$format
  case $distro in
    arch) extension=pkg.tar.zst ;;
    *) VERSION=${version/.r/\~r} ;;
  esac
  nfpm package --config packaging/nfpm.yaml --packager "$format" --target "$output/wgrs-x86_64.$extension"
done

# The archive is a checkout with everything that install.sh installs.
STAGE=$work/wgrs
install -D -t "$STAGE/target/release" -- "${binaries[@]}"
cp -R --parents -- packaging/{install.sh,system,user} assets/{icon{,-symbolic}.svg,fonts/OFL.txt} LICENSE README.md "$STAGE"
cp -- "$licenses" "$STAGE"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" --mode=u=rwX,go=rX \
  -C "$work" -c wgrs | gzip -9n >"$output/wgrs-x86_64.tar.gz"

cd "$output"
sha256sum wgrs-x86_64.* >SHA256SUMS
