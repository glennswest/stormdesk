# Specs

Specs are the source of truth for behaviour (ADR-0005). Every requirement has a stable ID so issues,
tests and PRs can cite it, e.g. `PANEL-012`.

## Rules for spec authors
- Describe what the user sees and does, with numbers where they matter (sizes, timings, limits).
- Cite public standards by name and version where they apply.
- Never describe or reference another project's implementation or name.
- Mark each requirement MUST / SHOULD / MAY and phase (M1–M5).
- Every MUST has at least one acceptance test written as Given/When/Then.

## Index
| Spec | Prefix | Phase |
|---|---|---|
| [compositor.md](compositor.md) | COMP | M1 |
| [panel.md](panel.md) | PANEL | M1 |
| [window-list.md](window-list.md) | WLIST | M1 |
| [session.md](session.md) | SESS | M1 |
| [login.md](login.md) | LOGIN | M1 |
| [boot.md](boot.md) | BOOT | M1 |
| [terminal.md](terminal.md) | TERM | M1 |
| [app-menu.md](app-menu.md) | MENU | M2 |
| [window-switcher.md](window-switcher.md) | SWITCH | M2 |
| [workspaces.md](workspaces.md) | WS | M2 |
| [snapping.md](snapping.md) | SNAP | M2 |
| [hot-corners.md](hot-corners.md) | HOT | M2 |
| [notifications.md](notifications.md) | NOTIF | M2 |
| [theme.md](theme.md) | THEME | M2 |
| [settings.md](settings.md) | SET | M3 |
| [extensions.md](extensions.md) | EXT | M4 |
| [acceptance/daily-use.md](acceptance/daily-use.md) | — | M2 exit |

## Template
Copy `_template.md`.
