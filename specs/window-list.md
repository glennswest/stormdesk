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
| WLIST-011 | MUST | M1 | A button is as wide as four times the panel's height. Where not all fit, they get narrower alike, down to the panel's height; one with no room for its label shows only its icon. (#81) |

Logic for WLIST-001…006, 008, 009 lives in `stormdesk-model::windows`, WLIST-010 in
`stormdesk-model::apps`, with unit tests.

## Detail
- **Windows.** The compositor sends the shell every toplevel (id, app-id, title, minimized,
  urgent) and the focused one over the private socket (ADR-0006), after the handshake and whenever
  any of it changes. The window list's requests go back the same way: activate (restores a
  minimized window), minimize, close.
- **Desktop entries (WLIST-010).** `$XDG_DATA_HOME/applications`, then each `$XDG_DATA_DIRS`
  entry's `applications`, subdirectories included (desktop-file IDs); the first directory with an ID
  wins and `Hidden=true` hides it. An app-id matches, in order: `<app-id>.desktop`, the same ignoring
  case, `StartupWMClass`, the last dot-separated part of the ID, the program `Exec` runs. Unknown
  app-ids get the `application-x-executable` icon and the window's title.
- **Right-click menu (WLIST-005).** The app's windows (most recent first), "New window" when the app
  has a command, "Pin to panel" (only an app with a command) or "Unpin from panel", and "Close
  window"/"Close all windows" when it has windows. A click on a group of several windows, one of them
  focused, shows the same window entries alone (WLIST-003). The menu is an overlay over the panel's
  output; it has the keyboard while open (arrows, Enter), and Esc or a click outside closes it.
- **Pins and order (WLIST-002, WLIST-008).** Kept in `$XDG_CONFIG_HOME/stormdesk/window-list.toml`
  (`pinned`, `order`: app-ids), written when the user pins, unpins or drops a button. Buttons have a
  fixed size along the panel; a drop moves a button by the number of buttons it was dragged across.
- **Urgency (WLIST-006).** An activation request whose token was not made good by the user's latest
  input (COMP-005) does not move focus; the compositor marks the window urgent, and the button shows
  the warning colour until the window is focused.

## Acceptance tests
**WLIST-003-a** — Given app A has one focused window, when its button is clicked, then the window is
minimized; clicking again restores and focuses it.
**WLIST-003-b** — Given app A has three windows, when its button is clicked, then a popup lists three
windows in most-recently-used order.
**WLIST-005-a** — Given app A with one window, when its button is right-clicked, then a menu opens
over the output with A's window first; Down and Enter activate that window and close the menu; a
click outside the menu, or Esc, closes it and asks nothing of the compositor.
**WLIST-006-a** — Given window B focused, when window A asks to be activated with a token made
without the user's input, then B keeps focus and A's button shows urgency until A is focused.
**WLIST-008-a** — Given buttons A, B, when A is dragged one button to the right, then the order is
B, A, and it is the same after the shell restarts.
**WLIST-010-a** — Given an entry `org.example.Editor.desktop` named "Text Editor", then a window with
that app-id is labelled "Text Editor"; a window of an unknown app-id is labelled with its title.
