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
loader=/lib64/ld-linux-x86-64.so.2
put "$program"
put "$loader"
libraries=$("$root$loader" --library-path "$root/usr/lib64" --list "$root$program" |
  sed -n 's/.*=> \(\/[^ ]*\) .*/\1/p')
for library in $libraries; do put "${library#"$root"}"; done
# One font: the theme's, else any other.
for name in 'Inter[[]*' 'NotoSans[[]*' 'NotoSans-Regular*' '*.ttf' '*.otf'; do
  font=$(find -L "$root/usr/share/fonts" -type f -name "$name" | sort | head -n 1)
  [ -z "$font" ] || break
done
[ -n "$font" ] || { echo "early-files: no font in $root/usr/share/fonts" >&2; exit 1; }
put "${font#"$root"}"
