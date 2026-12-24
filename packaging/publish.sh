#!/usr/bin/env bash
# Upload the RPMs of a passed scripts/release.sh to `dev` of forge's stormdesk channel (#80):
#   packaging/publish.sh tmp/stormdesk-rpms.tar TOKEN_FILE CA_FILE
# TOKEN_FILE is stormdesk's upload token, CA_FILE the certificate of forge's CA. The packages are
# one build: all are published or none. The same archive again changes nothing; other bytes under a
# published name are refused.
set -euo pipefail
(($# == 3)) || { sed -n '2,6s/^# \{0,1\}//p' "$0" >&2; exit 2; }
url=${STORMSTAR_URL:-https://stormstar.storm1.g8.lo}
archive=$1 token=$2 ca=$3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/rpms"
tar -C "$work/rpms" -xf "$archive"
commit=$(<"$work/rpms/commit")
[[ $commit =~ ^[0-9a-f]{40}$ ]] || { echo "the archive names no commit" >&2; exit 1; }
(cd "$work/rpms" && sha256sum --check --strict SHA256SUMS && tar -cf "$work/build.tar" -- *.rpm)
sha=$(sha256sum "$work/build.tar" | cut -d' ' -f1)
# The token goes through a file descriptor, so that no process list has it.
curl -sS --connect-timeout 10 --cacert "$ca" -o /dev/null "$url/channels/stormdesk/dev.repo" ||
  { echo "forge does not answer; $archive is not published: run this again when it does" >&2; exit 1; }
curl -sS --fail-with-body --cacert "$ca" \
  -H @<(printf 'Authorization: Bearer %s\n' "$(<"$token")") \
  -H 'Content-Type: application/x-tar' --data-binary "@$work/build.tar" \
  "$url/api/v1/channels/stormdesk/builds?sha256=$sha&source_repo=glennswest/stormdesk&source_commit=$commit"
echo
