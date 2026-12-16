# Window list — Spec

Prefix: WLIST · Phase: M1–M2

## Purpose
Show running applications in the panel, grouped by app, and let the user switch, minimize and close.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| WLIST-001 | MUST | M1 | One button per application (grouped by app-id), with icon; count badge when >1 window. |
| WLIST-002 | MUST | M1 | Pinned launchers and running apps share the strip; a pinned app shows a running indicator when open. |
| WLIST-003 | MUST | M1 | Click: if no window focused in group → focus most recent; if focused and single → minimize; if multiple → show window thumbnails/list popup. |
| WLIST-004 | MUST | M1 | Middle-click launches a new instance. |
| WLIST-005 | MUST | M1 | Right-click menu: window titles, new window, pin/unpin, close all. |
| WLIST-006 | MUST | M1 | Urgent state (xdg-activation request without token) shows an attention highlight until focused. |
| WLIST-007 | SHOULD | M2 | Hover over a group shows live thumbnails (ext-image-copy-capture) after 400 ms. |
| WLIST-008 | MUST | M1 | Drag to reorder pinned and running buttons; order persists. |
| WLIST-009 | MUST | M1 | Only windows on the current workspace are shown by default (setting: all workspaces). |
| WLIST-010 | MUST | M1 | App-id → icon/name resolved from XDG desktop entries; unknown app-ids get a generic icon and the window title. |

Logic for WLIST-001…006, 009, 010 lives in `stormdesk-model::windows` with unit tests.

## Acceptance tests
**WLIST-003-a** — Given app A has one focused window, when its button is clicked, then the window is
minimized; clicking again restores and focuses it.
**WLIST-003-b** — Given app A has three windows, when its button is clicked, then a popup lists three
windows in most-recently-used order.
