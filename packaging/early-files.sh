#!/bin/sh
# Put what the early boot screen needs into the tree of an initramfs (BOOT-009, docs/image.md):
#   early-files ROOT TREE
# ROOT has the stormdesk-greeter package installed; / for this machine.
set -eu
root=${1:?root directory with the packages}
root=${root%/}
tree=${2:?tree of the initramfs}
put() {
  mkdir -p "$tree${1%/*}"
  cp -L "$root$1" "$tree$1"
}
program=/usr/bin/stormdesk-early
put "$program"
# One font: the theme's, else any other.
for name in 'NotoSans[[]*' 'NotoSans-Regular*' '*.ttf' '*.otf'; do
  font=$(find -L "$root/usr/share/fonts" -type f -name "$name" | sort | head -n 1)
  [ -z "$font" ] || break
done
[ -n "$font" ] || { echo "early-files: no font in $root/usr/share/fonts" >&2; exit 1; }
put "${font#"$root"}"
# What the operating system is called, and its logo (THEME-010). An initramfs that has an os-release of its own
# keeps it.
for release in /etc/os-release /usr/lib/os-release; do
  [ -f "$root$release" ] && break
done
[ -f "$root$release" ] || exit 0
[ -e "$tree/etc/os-release" ] || [ -e "$tree/usr/lib/os-release" ] || {
  mkdir -p "$tree/usr/lib"
  cp -L "$root$release" "$tree/usr/lib/os-release"
}
logo=$(sed -n "s/^LOGO=[\"']\{0,1\}\([^\"']*\)[\"']\{0,1\}[[:space:]]*\$/\1/p" "$root$release" | tail -n 1)
case $logo in
  '') ;;
  /*) [ ! -f "$root$logo" ] || put "$logo" ;;
  *)
    # The themes' indexes are not there, so it goes where loose icons are looked for.
    for icon in "$root"/usr/share/pixmaps/"$logo".svg "$root"/usr/share/icons/hicolor/scalable/apps/"$logo".svg \
      "$root"/usr/share/pixmaps/"$logo".png "$root"/usr/share/icons/hicolor/*/apps/"$logo".png; do
      [ -f "$icon" ] || continue
      mkdir -p "$tree/usr/share/pixmaps"
      cp -L "$icon" "$tree/usr/share/pixmaps/"
      break
    done
    ;;
esac
