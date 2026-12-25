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
# Static and without C (ADR-0016, ADR-0017).
shipped=$(uname -m)-unknown-linux-gnu
stormrt=$(scripts/stormrt.sh)
cargo --config "$stormrt/config.toml" build --locked --release --workspace --exclude xtask --bins --target "$shipped"
cargo xtask check-static "$target/$shipped/release"
# A panic in one task must not end the program (#104).
cargo --config "$stormrt/config.toml" run --locked --release -p stormdesk-notifyd --example panics --target "$shipped"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
packaging/build-rpm.sh "$target/$shipped/release" "$out"
git rev-parse HEAD >"$out/commit"
(cd "$out" && sha256sum -- *.rpm >SHA256SUMS)
tar -C "$out" -cf stormdesk-rpms.tar commit SHA256SUMS $(cd "$out" && ls -- *.rpm)
echo "stormdesk-rpms.tar: $(<"$out/commit")"
