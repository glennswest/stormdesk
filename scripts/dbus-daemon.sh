#!/usr/bin/env bash
# Print the path of a dbus-daemon for the login test (LOGIN-009-a), whose session starts its own
# message bus: this machine's, or one out of Fedora's package, unpacked in DIR without privileges.
#   scripts/dbus-daemon.sh DIR
set -euo pipefail
(($# == 1)) || { sed -n '2,4s/^# \{0,1\}//p' "$0" >&2; exit 2; }
if command -v dbus-daemon; then exit; fi
mkdir -p "$1"
cd "$1"
rm -f -- *.rpm
dnf -y download --destdir=. --arch="$(uname -m)" dbus-daemon >&2
rpm2cpio dbus-daemon-*.rpm | cpio -idmu --quiet ./usr/bin/dbus-daemon
echo "$PWD/usr/bin/dbus-daemon"
