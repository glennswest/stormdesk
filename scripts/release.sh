#!/usr/bin/env bash
# The build that is published (#80), as sc-build runs it on a fresh build VM: every check of
# scripts/build.sh, then the RPMs of the same commit in stormdesk-rpms.tar. From the checkout:
#   mkdir -p tmp
#   SC_BUILD_LARGE=1 SC_BUILD_OUT=stormdesk-rpms.tar SC_BUILD_OUT_TO=$PWD/tmp/stormdesk-rpms.tar \
#     sc-build --wait scripts/release.sh
#   packaging/publish.sh tmp/stormdesk-rpms.tar TOKEN_FILE CA_FILE
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/build.sh
command -v rpmbuild >/dev/null || sudo -n dnf -y -q install rpm-build
target=${CARGO_TARGET_DIR:-target}
cargo build --locked --release --workspace --bins
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
packaging/build-rpm.sh "$target/release" "$out"
git rev-parse HEAD >"$out/commit"
(cd "$out" && sha256sum -- *.rpm >SHA256SUMS)
tar -C "$out" -cf stormdesk-rpms.tar commit SHA256SUMS $(cd "$out" && ls -- *.rpm)
echo "stormdesk-rpms.tar: $(<"$out/commit")"
