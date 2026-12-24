#!/usr/bin/env bash
# The build, as sc-build runs it on a fresh build VM: `sc-build scripts/build.sh`.
# Installs the pinned cargo-deny (the VM has none, and nothing is kept between builds), then runs
# every check `cargo xtask ci` makes.
set -euo pipefail
cd "$(dirname "$0")/.."

CARGO_DENY_VERSION=0.22.3 # keep in step with xtask's CARGO_DENY_VERSION
if ! cargo deny --version 2>/dev/null | grep -qx "cargo-deny $CARGO_DENY_VERSION"; then
  # From $HOME, so this repo's toolchain file does not apply to the tool's own build.
  (cd "$HOME" && cargo install --quiet --locked "cargo-deny@$CARGO_DENY_VERSION")
fi
# For the login test. Nothing can be installed on the VM.
DBUS_DAEMON=$(scripts/dbus-daemon.sh "${CARGO_TARGET_DIR:-target}/dbus-daemon")
export DBUS_DAEMON
exec cargo xtask ci
