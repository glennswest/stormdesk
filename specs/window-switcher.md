# Window switcher — Spec

Prefix: SWITCH · Phase: M2

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| SWITCH-001 | MUST | M2 | Alt+Tab shows a centred overlay of windows on the current workspace in MRU order, selection on the second item. |
| SWITCH-002 | MUST | M2 | Holding Alt, Tab/Shift+Tab or arrows move selection; releasing Alt focuses the selection; Esc cancels. |
| SWITCH-003 | MUST | M2 | Quick tap (Alt down/up < 150 ms with one Tab) switches without showing the overlay. |
| SWITCH-004 | MUST | M2 | Items show live thumbnail (≤ 240 px wide), icon and title; falls back to icon if capture unavailable. |
| SWITCH-005 | SHOULD | M2 | Alt+` cycles windows of the current app only. |
| SWITCH-006 | MUST | M2 | Minimized windows included after non-minimized ones; selecting restores them. |
| SWITCH-007 | MUST | M2 | The switcher is driven by the compositor (key grab) and rendered by the shell via proto messages. |

## Acceptance tests
**SWITCH-003-a** — Given windows A (focused) and B, when Alt+Tab is tapped quickly, then B is focused
and no overlay frame is presented.
