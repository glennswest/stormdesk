# Hot corners — Spec

Prefix: HOT · Phase: M2

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| HOT-001 | MUST | M2 | Each of the four corners of each output can trigger: none, workspace overview, window spread, show desktop, open menu, run command. Default: all none. |
| HOT-002 | MUST | M2 | Trigger requires pointer pressure: pointer in the 1×1 px corner for ≥ 150 ms or ≥ 100 px of accumulated motion against the edges (configurable). |
| HOT-003 | MUST | M2 | No trigger while a button is held or a fullscreen window is focused. |
| HOT-004 | MUST | M2 | Re-arm only after the pointer leaves a 50 px region around the corner. |
