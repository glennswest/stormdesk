# Application menu — Spec

Prefix: MENU · Phase: M2

## Purpose
A two-pane launcher: categories on one side, apps on the other, with type-to-search, favourites and
quick actions.

## Standards
- XDG Desktop Entry Specification 1.5; XDG Menu Specification 1.1 (categories);
  XDG Base Directory Specification; Desktop Entry `Actions`.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| MENU-001 | MUST | M2 | Opens from the panel button or Super, anchored to the button; closes on Esc, outside click, or launch. |
| MENU-002 | MUST | M2 | Layout: search field (focused on open), favourites column, category list, app list, session buttons (lock, log out, shut down). |
| MENU-003 | MUST | M2 | Categories derived from desktop-entry `Categories` mapped to: Accessories, Development, Education, Games, Graphics, Internet, Office, Multimedia, Science, Settings, System, Other. |
| MENU-004 | MUST | M2 | Hovering a category switches the app list after 150 ms dwell (no switch while the pointer moves diagonally toward the app list: into the triangle from where it was to the list's near edge). |
| MENU-005 | MUST | M2 | Search matches Name, GenericName, Keywords, Exec basename; fuzzy, case- and accent-insensitive; ranked: prefix > word-prefix > substring > fuzzy, ties by launch frequency. |
| MENU-006 | MUST | M2 | First result ≤ 16 ms after keystroke for 2,000 entries (measured in model benchmark). |
| MENU-007 | MUST | M2 | Enter launches the top result; arrows move; Tab cycles panes. |
| MENU-008 | MUST | M2 | Right-click an app: add/remove favourite, pin to panel, desktop actions, uninstall (if a package backend is present). |
| MENU-009 | MUST | M2 | Menu index updates within 2 s of desktop entries being added/removed (inotify). |
| MENU-010 | SHOULD | M4 | Search providers from extensions (calculator, files, settings pages) appear as sections below apps. |
| MENU-011 | MUST | M2 | Honours `NoDisplay`, `Hidden`, `OnlyShowIn`/`NotShowIn` with desktop name `stormdesk`, `TryExec`. |
| MENU-012 | MUST | M1 | The panel's menu button always leads to About stormdesk: a window with the version, Slint's attribution (ADR-0002) and the licences of the software in stormdesk, closed by Esc or its close button. Until the full menu (#28), the button opens a list: Terminal, Settings, About stormdesk, Log out (#84). |

Logic for MENU-003, 005, 006, 009, 011 lives in `stormdesk-model::menu`.

## Acceptance tests
**MENU-005-a** — Given entries "Text Editor" (Keywords: notepad) and "Terminal", when the user types
"te", then "Terminal" and "Text Editor" both match with prefix rank; typing "note" returns "Text Editor".
**MENU-011-a** — Given an entry with `NoDisplay=true`, then it never appears in categories or search.
