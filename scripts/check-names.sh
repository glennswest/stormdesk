#!/usr/bin/env bash
# Fail if any denylisted third-party name appears in the tree (ADR-0005).
# The denylist stores SHA-256 hashes of lowercase words, so the names never appear in the repo.
set -euo pipefail
cd "$(dirname "$0")/.."
exec cargo run -q -p xtask -- check-names
