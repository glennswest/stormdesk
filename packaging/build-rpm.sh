#!/usr/bin/env bash
# stormdesk's packages (#80, #81), not signed (the package server signs what it is sent):
#   packaging/build-rpm.sh PROGRAMS OUTDIR
# PROGRAMS is the directory with the release programs.
set -euo pipefail
# What is packaged is for every user, whatever the umask of who builds it is.
umask 022
programs=$(realpath "${1:?directory of the programs}")
mkdir -p "${2:?output directory}"
out=$(realpath "$2")
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
commit=$(git rev-parse HEAD)
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
# A later commit's package is newer.
release=$(date -u -d "@$SOURCE_DATE_EPOCH" +%Y%m%d%H%M%S).g${commit:0:12}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stage=$work/stage
for p in compositor shell settings settingsd notifyd open bus session greeter login early terminal; do
  install -D -m 755 "$programs/stormdesk-$p" "$stage/usr/bin/stormdesk-$p"
done
install -D -m 644 data/wayland-sessions/stormdesk.desktop "$stage/usr/share/wayland-sessions/stormdesk.desktop"
for u in data/systemd/user/*; do install -D -m 644 "$u" "$stage/usr/lib/systemd/user/${u##*/}"; done
for f in stormdesk stormdesk-autologin; do install -D -m 644 "data/pam.d/$f" "$stage/etc/pam.d/$f"; done
# Who is logged in is in /etc/stormdesk/login.conf, which no package has: an upgrade must not reset it (#132).
install -d -m 755 "$stage/etc/stormdesk"
install -D -m 755 packaging/early-files.sh "$stage/usr/libexec/stormdesk/early-files"
system=$stage/usr/lib/systemd/system
install -D -m 644 data/systemd/system/stormdesk-login.service "$system/stormdesk-login.service"
# Images are put together from packages alone, so the package itself says that it is started.
mkdir -p "$system/graphical.target.wants"
ln -s ../stormdesk-login.service "$system/graphical.target.wants/stormdesk-login.service"
# The name that a login screen has on every system (#131). A link in /etc, of another one, comes before it.
ln -s stormdesk-login.service "$system/display-manager.service"
install -D -m 644 data/applications/stormdesk-terminal.desktop "$stage/usr/share/applications/stormdesk-terminal.desktop"
install -D -m 644 data/applications/stormdesk-settings.desktop "$stage/usr/share/applications/stormdesk-settings.desktop"
install -D -m 644 data/portal/stormdesk.portal "$stage/usr/share/xdg-desktop-portal/portals/stormdesk.portal"
install -D -m 644 data/portal/stormdesk-portals.conf "$stage/usr/share/xdg-desktop-portal/stormdesk-portals.conf"
# The page Date & Time of the stormsettings app (ADR-0021); nothing reads it where that is not installed.
page=$stage/usr/share/stormsettings/pages/date-time
install -D -m 755 "$programs/stormdesk-time-page" "$page/stormdesk-time-page"
install -D -m 644 crates/stormdesk-time-page/manifest.toml "$page/manifest.toml"
install -D -m 644 crates/stormdesk-theme/third-party.txt "$stage/usr/share/doc/stormdesk/third-party.txt"
mkdir -p "$stage/usr/share/icons"
cp -r assets/icons/stormdesk "$stage/usr/share/icons/"
# The checkout's own modes came along (#126).
chmod -R u=rwX,go=rX "$stage/usr/share"
rpmbuild -bb --quiet --define "_topdir $work/top" --define "_buildhost stormdesk.invalid" \
  --define "use_source_date_epoch_as_buildtime 1" --define "build_mtime_policy clamp_to_source_date_epoch" \
  --define "VERSION $version" --define "RELEASE $release" --define "COMMIT $commit" --define "STAGE $stage" \
  packaging/stormdesk.spec
rm -f "$out"/stormdesk*.rpm
find "$work/top/RPMS" -name '*.rpm' -exec cp {} "$out/" \;
# Installing them must bring no C library along (ADR-0016).
for package in "$out"/stormdesk*.rpm; do
  if rpm -qp --requires --recommends "$package" | grep -E '^rtld|\.so|^(glibc|libgcc|dbus)'; then
    echo "${package##*/} asks for a C library" >&2
    exit 1
  fi
done
# Every user can read and use all of it (#126).
for package in "$out"/stormdesk*.rpm; do
  if rpm -qp --qf '[%{FILEMODES:perms} %{FILENAMES}\n]' "$package" | grep -vE '^(-r..r..r|dr.xr.xr.x|l)'; then
    echo "${package##*/} has files that not every user can read" >&2
    exit 1
  fi
done
(cd "$out" && sha256sum stormdesk*.rpm)
