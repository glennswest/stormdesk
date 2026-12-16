# Settings — Spec

Prefix: SET · Phase: M3

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| SET-001 | MUST | M3 | `stormdesk-settings` is one app with a sidebar of pages: Appearance, Panel, Displays, Keyboard, Mouse & Touchpad, Shortcuts, Sound, Network, Power, Notifications, Workspaces, Windows, Hot Corners, Default Apps, Users, Extensions, About. |
| SET-002 | MUST | M3 | Every setting is a typed key in `stormdesk-proto::settings` with default, range and description; UI pages are generated or hand-built against those keys. |
| SET-003 | MUST | M3 | Changes apply live (no restart) and are stored by settingsd in `$XDG_CONFIG_HOME/stormdesk/settings.toml`. A change is live only once it is stored; a failed write leaves the value and the file unchanged, and the file is replaced atomically. |
| SET-004 | MUST | M3 | Settings search across all page labels and key descriptions. |
| SET-005 | MUST | M3 | Admin defaults from `/etc/stormdesk/settings.d/*.toml`; keys can be locked by admins (government/enterprise deployment). `locked` is an array of setting keys; an admin file that is malformed (including its `locked` list) stops settingsd from starting, naming the file, rather than being skipped. |
| SET-006 | MUST | M1 | Displays page: arrangement by drag, scale, refresh, primary, with a 15 s revert-confirm dialog. The arrangement is saved per set of connected monitors and applied by the compositor (COMP-015); an administrator can set the default arrangement for all users (#43). |

## Default shortcuts
| Action | Keys |
|---|---|
| Open menu | Super |
| Switch windows | Alt+Tab |
| Workspace left/right | Ctrl+Alt+Left/Right |
| Overview / window spread | Ctrl+Alt+Up / Down |
| Tile | Super+arrows |
| Lock | Super+L |
| Terminal | Ctrl+Alt+T |
| Show desktop | Super+D |
