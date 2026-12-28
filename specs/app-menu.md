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
| MENU-001 | MUST | M2 | Opens from the panel button or Super (pressed and let go alone; again, it closes the menu), anchored to the button; closes on Esc, outside click, or launch. |
| MENU-002 | MUST | M2 | Layout: down the left side, on a shade of its own, the favourites and at its foot Log out and Shut down (SESS-004, SESS-005; Shut down where the session can do it); beside it at the top the search field (focused on open), below it the category list (headed by all apps) and the app list, and at the foot About (MENU-012). Apps, categories and the ways to leave show with their icon (THEME-005). (#109) Favourites and launch counts are kept in `$XDG_CONFIG_HOME/stormdesk/menu.toml`; without the file, Terminal and Settings are the favourites. |
| MENU-003 | MUST | M2 | Categories derived from desktop-entry `Categories` mapped to: Accessories, Development, Education, Games, Graphics, Internet, Office, Multimedia, Science, Settings, System, Other. |
| MENU-004 | MUST | M2 | Hovering a category switches the app list after 150 ms dwell (no switch while the pointer moves diagonally toward the app list: into the triangle from where it was to the list's near edge). |
| MENU-005 | MUST | M2 | Search matches Name, GenericName, Keywords, Exec basename; fuzzy, case- and accent-insensitive; ranked: prefix > word-prefix > substring > fuzzy, ties by launch frequency. |
| MENU-006 | MUST | M2 | First result ≤ 16 ms after keystroke for 2,000 entries (measured in model benchmark). |
| MENU-007 | MUST | M2 | Enter launches the top result; arrows move; Tab cycles panes. |
| MENU-008 | MUST | M2 | Right-click an app: add/remove favourite, pin to panel, desktop actions, uninstall (if a package backend is present). |
| MENU-009 | MUST | M2 | Menu index updates within 2 s of desktop entries being added/removed (inotify). |
| MENU-010 | SHOULD | M4 | Search providers from extensions (calculator, files, settings pages) appear as sections below apps. |
| MENU-011 | MUST | M2 | Honours `NoDisplay`, `Hidden`, `OnlyShowIn`/`NotShowIn` with desktop name `stormdesk`, `TryExec`. |
| MENU-012 | MUST | M1 | The panel's menu button always leads to About, called after the operating system (THEME-010; "About stormdesk" where that has no name): a window with the operating system's logo and name, the desktop's version, Slint's attribution (ADR-0002) and the licences of the software in stormdesk, closed by Esc or its close button. |
| MENU-013 | MUST | M1 | An app whose entry has `Terminal=true` starts in stormdesk's terminal, from the menu and from the panel. |

Logic for MENU-003, 005, 006, 009, 011 lives in `stormdesk-model::menu`.

## Acceptance tests
**MENU-005-a** — Given entries "Text Editor" (Keywords: notepad) and "Terminal", when the user types
"te", then "Terminal" and "Text Editor" both match with prefix rank; typing "note" returns "Text Editor".
**MENU-013-a** — Given an entry with `Terminal=true`, then its command is `stormdesk-terminal -e` and what
`Exec` says, and the program it is found by is still its own.
**MENU-011-a** — Given an entry with `NoDisplay=true`, then it never appears in categories or search.
**MENU-001-a** — Given the panel and an installed app "App A", when the user clicks the menu button and
types "app" and Enter, then the menu closes and App A starts; opened again, Esc closes it.
**MENU-001-b** — Given a session, when Super is pressed and let go with nothing in between, then the menu
opens, or closes if it is open; Super with another key or a click does not open it.
**MENU-002-a** — Given the open menu, when the user right-clicks an app and chooses Add to favourites,
then it is a favourite the next time too.
