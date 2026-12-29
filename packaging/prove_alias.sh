#!/usr/bin/env bash
# The login's second name, display-manager.service (#131), with StormCOS Lite's service manager and the
# greeter's own package, on a build VM and not as root:
#   packaging/prove_alias.sh GREETER_RPM RUSTYSD_COMMIT
# A program that waits stands in for the login itself, which needs a display.
set -euo pipefail
rpm=$(realpath "${1:?package}") commit=${2:?commit of rustysd}
work=$(mktemp -d)
pid=
trap '[[ -z $pid ]] || kill "$pid" 2>/dev/null || true; rm -rf "$work"' EXIT
git clone -q https://github.com/glennswest/rustysd "$work/src"
git -C "$work/src" checkout -q "$commit"
(cd "$work/src" && CARGO_TARGET_DIR=$work/target cargo build -q --locked)
rustysd=$work/target/debug/rustysd
mkdir "$work/root"
(cd "$work/root" && rpm2cpio "$rpm" | cpio -idm --quiet)
units=$work/root/usr/lib/systemd/system
mkdir "$units/stormdesk-login.service.d"
printf '[Service]\nExecStart=\nExecStart=/usr/bin/sleep 1000\n' >"$units/stormdesk-login.service.d/wait.conf"
# As before the upgrade.
mv "$units/display-manager.service" "$work/link"
mkdir "$work/base"
"$rustysd" --unit=graphical.target --unit-path="$units" --runtime-dir="$work/run" --log-dir="$work/log" \
  --stamp-dir="$work/stamps" --directory-base="$work/base" --status-socket="$work/status" \
  --syslog-socket="$work/syslog" --journal-socket="$work/journal" \
  --no-kernel-log --no-power-key --no-cgroups --no-console --forward=none </dev/null &
pid=$!
export RUSTYSD_RUNTIME_DIR=$work/run RUSTYSD_UNIT_PATH=$units RUSTYSD_LOG_DIR=$work/log
ctl() { "$rustysd" systemctl "$@"; }
fail() { echo "prove-alias: $*" >&2; ctl status stormdesk-login >&2 || true; exit 1; }
up() { for _ in {1..100}; do ! ctl is-active -q "$1" 2>/dev/null || return 0; sleep 0.1; done; fail "$1 is not active"; }
main() { ctl show -P MainPID "$1"; }
up stormdesk-login
! ctl status display-manager || fail "the name is there before the package has it"
before=$(main stormdesk-login)
mv "$work/link" "$units/display-manager.service"
# Nothing is told to the running manager: the package has no script that would.
up display-manager
ctl status display-manager
[[ $(main display-manager) == "$before" ]] || fail "the name is of another process"
ctl restart display-manager
up display-manager
after=$(main stormdesk-login)
[[ $after != "$before" && $after != 0 ]] || fail "it was not started again"
ctl daemon-reload
up display-manager
[[ $(main display-manager) == "$after" ]] || fail "reading the units again changed the process"
echo "prove-alias: display-manager is stormdesk-login: status, is-active, restart ($before, then $after)"
