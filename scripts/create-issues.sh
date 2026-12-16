#!/usr/bin/env bash
# Create GitHub labels and issues from backlog/epics.yaml.
# Usage: scripts/create-issues.sh <owner/repo> [--dry-run]
# Requires: gh (authenticated), yq v4.
set -euo pipefail

repo="${1:?usage: $0 <owner/repo> [--dry-run]}"
dry="${2:-}"
file="$(dirname "$0")/../backlog/epics.yaml"

run() { if [[ "$dry" == "--dry-run" ]]; then echo "+ $*"; else "$@"; fi; }

for phase in M0 M1 M2 M3 M4 M5; do
  run gh label create "phase:$phase" --repo "$repo" --color BFD4F2 --force
done

n_epics=$(yq '.epics | length' "$file")
for ((e = 0; e < n_epics; e++)); do
  eid=$(yq ".epics[$e].id" "$file")
  etitle=$(yq ".epics[$e].title" "$file")
  phase=$(yq ".epics[$e].phase" "$file")
  run gh label create "epic:$eid" --repo "$repo" --color 5319E7 --description "$etitle" --force

  n_tasks=$(yq ".epics[$e].tasks | length" "$file")
  for ((t = 0; t < n_tasks; t++)); do
    title=$(yq ".epics[$e].tasks[$t].title" "$file")
    specs=$(yq -o=csv ".epics[$e].tasks[$t].specs // []" "$file")
    crate=$(yq ".epics[$e].tasks[$t].crate // \"\"" "$file")
    body="Epic: $eid — $etitle
Phase: $phase
Specs: ${specs:-none}
Crate: ${crate:-see spec}

## Acceptance
All acceptance tests for the listed spec IDs pass in CI. See \`specs/\`.

## Rules
Follow CLAUDE.md (clean room, licensing, crate boundaries)."
    run gh issue create --repo "$repo" --title "[$eid] $title" --body "$body" \
      --label "epic:$eid" --label "phase:$phase"
  done
done
