# Panel — Spec

Prefix: PANEL · Phase: M1–M3

## Purpose
A single bar along a screen edge that gives access to apps, running windows, system status and time.

## Standards
- wlr-layer-shell-unstable-v1; StatusNotifierItem / StatusNotifierWatcher (freedesktop draft);
  xdg-activation-v1.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| PANEL-001 | MUST | M1 | One panel per output (PANEL-010), bottom edge, 40 logical px, exclusive zone. |
| PANEL-002 | MUST | M1 | Zones left→right: menu button (stormdesk's mark and "Menu", the mark alone on a vertical panel, #109), pinned launchers + window list, spacer, tray, status icons, clock. |
| PANEL-003 | MUST | M1 | Clock shows local time HH:MM, of 24 hours or twice 12 as the user's locale has it or as `clock.hours` (`automatic`, `24`, `12`) says; updates on the minute boundary, and within a second when the time zone or the clock is changed (#117); click opens a calendar popup: today's date, a month in weeks from the locale's first day, arrows or Page Up and Page Down to other months, Home back to this one, and a button to the Date & Time page: `stormsettings date-time` where that app is installed with our page (SET-017), else SET-015's. |
| PANEL-004 | MUST | M1 | Tray hosts StatusNotifierItems: icon, tooltip, left-click Activate, right-click menu (dbusmenu). |
| PANEL-005 | MUST | M2 | Status icons: network, sound (scroll changes volume ±5%), battery when present, notifications count. |
| PANEL-006 | SHOULD | M3 | Panel edge (bottom/top/left/right), height (24–64 px), auto-hide, and per-output panels configurable. |
| PANEL-007 | MUST | M2 | Applets are slots: built-in applets and Wasm extension applets (EXT) share one layout model. |
| PANEL-008 | MUST | M1 | Popups (menus, calendar) are layer-shell overlays anchored to the invoking item, closed by Esc or outside click. |
| PANEL-009 | MUST | M1 | Panel is fully keyboard navigable: Super opens menu; Super+Alt+P focuses panel; arrows move; Enter activates. |
| PANEL-010 | MUST | M1 | One panel on each output, at the edge and height the settings give, sized to and drawn at the scale of that output; a panel is added when an output appears and removed when it goes (#67). |

## Keyboard (PANEL-009)
The compositor owns Super+Alt+P: it gives the keyboard to the panel on the output under the pointer
(the panel's layer surface takes the keyboard on demand), and gives it back to the window that had
it when the panel lets go (Esc). On the panel, Left/Right (Up/Down on a vertical panel) move between
the menu button, the window-list buttons and the clock; Enter or Space activates; the menu key opens
a window-list button's menu. Super alone opening the application menu comes with the menu (#28).

## Acceptance tests
**PANEL-010-a** — Given two outputs, there is a panel on each, sized to its output; when a third is
plugged in it gets one; when one is unplugged its panel goes and the others stay.
**PANEL-003-a** — Given time 09:59:59.5, when 0.5 s elapse, then the clock reads 10:00 within 100 ms.
**PANEL-003-b** — Given any month, then the calendar has each of its days under its weekday, in six weeks that begin on Monday
or Sunday.
**PANEL-003-c** — Given `stormsettings` with our page, then the calendar's button starts it on that page; without, our own
Settings.
**PANEL-004-a** — Given an app registers a StatusNotifierItem, then its icon appears in the tray within
500 ms, and right-click shows its menu.
**PANEL-009-a** — Given window A focused, when the user presses Super+Alt+P, then the panel has the
keyboard (A is still the window list's focused window); Right moves along the items and Enter
activates the one it is on; Esc gives the keyboard back to A.
**PANEL-008-a** — Given the calendar popup is open, when Esc is pressed, then it closes and focus
returns to the previously focused window.
