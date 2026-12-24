#!/usr/bin/env bash
# Build the pushed commit with every check on a fresh build VM and, when it passed, publish its
# RPMs to `dev` of forge's stormdesk channel (#80). From the checkout:
#   packaging/build-and-publish.sh TOKEN_FILE CA_FILE
# A build that fails publishes nothing.
set -euo pipefail
(($# == 2)) || { sed -n '2,5s/^# \{0,1\}//p' "$0" >&2; exit 2; }
cd "$(dirname "$0")/.."
mkdir -p tmp
archive=$PWD/tmp/stormdesk-rpms.tar
rm -f "$archive"
commit=$(git rev-parse HEAD)
SC_BUILD_LARGE=1 SC_BUILD_OUT=stormdesk-rpms.tar SC_BUILD_OUT_TO=$archive \
  sc-build --wait scripts/release.sh
built=$(tar -xOf "$archive" commit)
[[ $built == "$commit" ]] || { echo "built $built, not $commit; nothing published" >&2; exit 1; }
packaging/publish.sh "$archive" "$1" "$2"
