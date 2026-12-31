# Settings — Spec

Prefix: SET · Phase: M3

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| SET-001 | MUST | M3 | `stormdesk-settings` is one app that opens on all its pages, each a tile with a picture and its name; a page has its name at the top and "All settings", which leads back (#109). Only pages with something in them are shown. The pages, as they come: Appearance, Panel, Displays, Keyboard, Mouse & Touchpad, Shortcuts, Sound, Network, Power, Notifications, Workspaces, Windows, Hot Corners, Default Apps, Users, Accessibility, Extensions, About. |
| SET-002 | MUST | M3 | Every setting is a typed key in `stormdesk-proto::settings` with default, range and description; UI pages are generated or hand-built against those keys. |
| SET-003 | MUST | M3 | Changes apply live (no restart) and are stored by settingsd in `$XDG_CONFIG_HOME/stormdesk/settings.toml`. A change is live only once it is stored; a failed write leaves the value and the file unchanged, and the file is replaced atomically. |
| SET-004 | MUST | M3 | Settings search across all page labels and key descriptions. |
| SET-005 | MUST | M3 | Admin defaults from `/etc/stormdesk/settings.d/*.toml`; keys can be locked by admins (government/enterprise deployment). `locked` is an array of setting keys; an admin file that is malformed (including its `locked` list) stops settingsd from starting, naming the file, rather than being skipped. |
| SET-006 | MUST | M1 | Displays page: arrangement by drag, scale, refresh, how the picture is turned (COMP-029), primary, with a 15 s revert-confirm dialog. The arrangement is saved per set of connected monitors and applied by the compositor (COMP-015); an administrator can set the default arrangement for all users (#43). |
| SET-007 | MUST | M1 | The About page shows the operating system's logo and name (THEME-010), the desktop's version, Slint's attribution (ADR-0002) and the licences of the software in stormdesk (#84). |
| SET-008 | MUST | M1 | The Appearance page switches between light and dark with two buttons, the one in use marked; the whole desktop changes at once (THEME-009). Where settingsd cannot store it, the page says why. The pages show the values in use, not the defaults. (#81) Below them are reduced motion and the size of text (THEME-012, TERM-012). (#129) |
| SET-009 | MUST | M1 | A page shows only its own settings, each with the values it can have and the one in use, and stores a choice at once; one that cannot be stored goes back to the value in use, and the page says why. The Panel page has the panel's edge and height (in steps of 8) and whether the window list shows every workspace. (#81) |
| SET-011 | MUST | M1 | The Mouse & Touchpad page has the pointer's size (THEME-011) and how mice and touchpads behave (COMP-026, COMP-028). Where a page has more rows than room, they scroll, and the row that gets the keyboard comes into view. (#129) |
| SET-012 | MUST | M1 | `stormdesk-settings list`, `get KEY` and `set KEY VALUE` read and change the settings of the schema from a shell or a script in the user's session, without a window. A value that the key does not accept is refused, with those it does. The arrangement of monitors is not among them (SET-014). (#129) |
| SET-013 | MUST | M1 | The Accessibility page has a switch each for high contrast (THEME-007), large text (`larger`), a large pointer (`large`), finding the pointer with Ctrl (COMP-028) and reduced motion (COMP-013). A size above the usual that was chosen elsewhere shows as on; off is the usual size. (#129) |
| SET-014 | MUST | M1 | `stormdesk-settings monitors` lists the monitors in use, with their modes; `monitor NAME CHANGE...` changes one, called by its connector: `mode=1920x1080` or with `@60`, `scale=1.5`, `rotation=left`, `primary`. It is used at once and saved as by the Displays page's Keep, without its countdown; what the monitor cannot do is refused, with what it can. From outside the session, as by ssh, it finds the user's session on the machine. (#129) |
| SET-015 | MUST | M1 | The Date & Time page, also `stormdesk-settings --page "Date & Time"`, shows the time, the date and the time zone, and has the clock's hours (PANEL-003). Where the system has a time service (`/run/lite/timedate.sock`, #117) it changes the zone, found by its city and listed with its offset from UTC, turns time from the network on and off and says whether the clock is in step, and sets it by hand while that is off. The service decides who may; what it refuses is said with its reason. Without the service the page says so. (#117) |
| SET-016 | MUST | M1 | The Firewall page shows whether the firewall is on, each network interface with its zone (Public, Home, Work, Trusted) and what a zone's networks can reach: services in plain words as switches, and ports, which can be added and removed. Advanced has the zone's rules as the firewall lists them, all traffic blocked with its undo, and the defaults put back. It looks with the firewall's own command and changes with the same one through `sudo`, never by editing files; each change is for now and for good, and is asked first with what it exposes and the user's password. (#134) |
| SET-017 | MUST | M1 | The Date & Time page is also a plugin of the `stormsettings` app (ADR-0021): `date-time`, in the group System, in `/usr/share/stormsettings/pages/date-time`. It shows and changes what SET-015 does, over the same service, and names `clock.hours` as a key kept by settingsd. Without the service it has the time and the clock's hours, and says that the clock cannot be changed. (#117) |
| SET-010 | MUST | M1 | The Users page lists the accounts (LOGIN-002), each with a switch "Automatic login"; one at a time is on. A change asks for the user's own password and is made by `sudo stormdesk-login --automatic` (LOGIN-015), so only who may administer the machine can make it. The password goes to `sudo` alone, by its standard input, and is not kept. When it is refused, or there is no `sudo`, the switch goes back and the page says why. (#132) |

**SET-010-a** — Given a user who may use `sudo`, when the switch is turned on and the password typed, then the
file names the user; given one who may not, or a wrong password, then nothing changes and the page says so.
**SET-001-a** — Given the settings window, when a tile is clicked, then its page shows; "All settings" shows
the tiles again.
**SET-008-a** — Given a session, when the user opens Settings from the menu and presses Dark, then the
settings window, the panel, the menu and the background are dark; Light turns them back.

## Displays page (SET-006)

The page draws the connected monitors to scale as one desktop. A monitor dropped after a drag goes
to the nearest place where it shares an edge with another and overlaps none, lined up with that
neighbour's edge when within 48 logical px; a drop that would split the desktop in two is refused.
Each monitor has a mode (resolution and refresh rate, from those it offers) and a scale (100 % to
300 %); one is primary. The page reads and changes the monitors through the compositor's output
management (the standard wlr-output-management protocol, COMP-015).

**Apply** tries the arrangement out. A dialog then asks to keep it and counts down from 15 s;
**Revert**, or the time running out, puts the previous arrangement back. **Keep** saves it to the
user's arrangements file, `$XDG_CONFIG_HOME/stormdesk/displays.toml`, replacing the arrangement
saved for the same monitors; the compositor reads the file again when it changes. A new primary
takes effect when kept. A user file that cannot be parsed is moved aside to
`displays.toml.rejected` before a new one is written.

With more than one monitor connected, **Screens** chooses how they are used: extended, mirrored, only the
external ones, only the built-in one (COMP-027; those that there are). A choice is used at once and asks to be
kept in the same way; not kept, or when a monitor comes or goes before it is, the one before is back. The page
shows the monitors that have a part of the desktop. Where larger text (THEME-012) needs the room, the drawing of
the monitors gets smaller, so that the buttons below it stay on a screen of 900 × 600 logical px. On a monitor that stands on its side the
window can be as narrow as 360 logical px (more with larger text), and choices that were beside each other are
below each other.

The administrator's default for all users is `/etc/stormdesk/displays.toml`, in the same form
(see `specs/compositor.md`, COMP-015); the page does not write it.

**SET-006-a** — Given two monitors side by side, when the second is dragged below the first and
applied, then the compositor places it there; when not kept, it is back beside the first once the
countdown ends, and nothing is saved.
**SET-006-b** — Given the same drag with the second made primary, when it is applied and kept,
then the user's file holds the arrangement for these monitors, the compositor uses it, and the
second is primary.
**SET-014-a** — Given two monitors, when the first is turned and scaled by its name, then the second stays beside it; a mode it
lacks is refused with those it has.
**SET-014-b** — Given a session, when a terminal in it turns the monitor, then the desktop is turned at once, and back.
(`cargo xtask drm-test`)
**SET-015-a** — Given a time service, when the page asks and changes, then it sends one line each time and shows the answer; a
refusal's reason is shown.
**SET-017-a** — Given a time service, when the plugin is opened, its switch turned, a time written, a city looked for and
chosen, then it sends one line for each change and shows the answer; a refusal's reason is shown.
**SET-017-b** — Given the plugin's manifest, then the page API reads it, and its key has the values and default of settingsd's.
**SET-016-a** — Given a running firewall, then the page has each network with its zone, an interface in none being in the default
zone, and the zone's services and ports; one that is off or missing is said to be so.
**SET-016-b** — Given a change and the right password, then the permanent rule is made and then the one in force; a wrong password
or a refusal of the first changes nothing.
**SET-016-c** — Given a change that opens something, then the question before it says what can be reached, and from where.
**SET-012-b** — Given a session, when a terminal in it sets a key, then `get` has the new value and the desktop follows.
(`cargo xtask drm-test`)
**SET-011-a** — Given the largest text on a screen of 900 × 600 logical pixels, when Tab goes down the Mouse & Touchpad page,
then its last row comes into view.
**SET-012-a** — Given `set panel.height 480`, then nothing changes, the program says that it can be 24 to 64, and fails.
**SET-006-c** — Given two monitors, when mirroring is chosen, then the page shows one; when it is not kept, both are
back where they were; when it is kept, it is in the user's file, and the arrangement is still there.

## Default shortcuts
| Action | Keys |
|---|---|
| Open menu | Super |
| Switch windows | Alt+Tab |
| Workspace left/right | Ctrl+Alt+Left/Right |
| Overview / window spread | Ctrl+Alt+Up / Down |
| Tile | Super+arrows |
| Lock | Super+L |
| Extend, mirror or use one screen (COMP-027) | Super+P |
| Terminal | Ctrl+Alt+T |
| Show desktop | Super+D |
