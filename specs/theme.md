# Theme — Spec

Prefix: THEME · Phase: M2

## Purpose
An original, calm, professional look: neutral greys, one accent colour, generous but compact
spacing, subtle depth. Original work — no reference assets from other projects.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| THEME-001 | MUST | M2 | Design tokens defined once in `stormdesk-theme`: colours (surface levels 0–3, text primary/secondary/disabled, accent, accent-text, success, warning, error, focus ring), spacing scale (2,4,8,12,16,24,32), radii (4,6,10), typeface (Noto Sans, which the packages require; elsewhere the system's sans-serif, #98), type scale (11,13,15,20,28 px), motion durations (100,150,200,250 ms), elevation shadows (0–3). |
| THEME-002 | MUST | M2 | Light and dark variants; accent selectable from 8 presets or custom; all text/background pairs meet WCAG 2.2 AA contrast (checked by a unit test). |
| THEME-003 | MUST | M2 | Slint style consumes tokens; no hard-coded colours in shell or settings `.slint` files, and every window names the theme's typeface (`cargo xtask check-colours`). The theme's own widgets (`stormdesk-theme/ui/widgets.slint`: button, combo box) are drawn from the tokens and written beside `tokens.slint` for every crate's build; `.slint` files do not import the toolkit's standard widgets (`cargo xtask check-colours`), except the attribution Slint's licence names, `AboutSlint`, in the About view (ADR-0002). |
| THEME-004 | MUST | M2 | Export tokens as a GTK 3/4 colour scheme and a Qt colour scheme so third-party apps match; set `color-scheme` preference via the settings portal. settingsd writes `gtk-3.0/gtk.css`, `gtk-4.0/gtk.css` (named colours) and `stormdesk/qt-colors.conf` (a `[ColorScheme]` palette) under the user's configuration directory at start and on each colour-scheme change, replacing only files that are absent or carry its marker line. It is the backend of `org.freedesktop.impl.portal.Settings` (`data/portal/`): `org.freedesktop.appearance` `color-scheme` (1 dark, 2 light), `accent-color` and `contrast` (1 high, 0 no preference), with `SettingChanged` on change. |
| THEME-005 | MUST | M2 | Original icon theme following the Icon Theme Specification 0.13; fallback to the `hicolor` base. `assets/icons/stormdesk`: scalable SVGs by context (actions, places, status, devices, apps, mime types) in the light palette's colours; `cargo xtask check-icons` checks the index, directories, colours and that every icon parses. |
| THEME-006 | MUST | M2 | Original cursor theme; cursor-shape-v1 names supported. Every cursor-shape-v1 name as an Xcursor file at 24, 32, 48, 64 and 96 px, black with a white edge so that it shows on light and on dark, in `assets/icons/stormdesk/cursors`, drawn by `cargo xtask cursors`; the build checks the files match. Clients on stormdesk-platform load it by `XCURSOR_THEME` and `XCURSOR_SIZE`. |
| THEME-008 | MUST | M1 | An original desktop background, drawn from the theme for the output's own size in pixels, light or dark with the colour scheme: a soft fall of colour with three broad waves, dithered so that it shows no bands. `stormdesk-theme` computes it, so nothing is stored or scaled. (#81) |
| THEME-007 | MUST | M1 | `appearance.high-contrast` (off) gives the light and the dark variant colours in which all text has at least 7:1 on what it is on, with outlines and the focus ring as strong as text; every stormdesk window and title bar follows at once, and so do the exported colours and the portal's `contrast` (THEME-004). It has one accent. Text's size is THEME-012. (#129) |
| THEME-010 | MUST | M1 | The screens that say what machine this is, the boot screen, the greeter and About, have the operating system's name and logo, not the desktop's (#120): from `/etc/os-release`, else `/usr/lib/os-release`, `NAME` (else `PRETTY_NAME`) as the name, `PRETTY_NAME` below it in About, and `LOGO` as an icon's name (looked up as THEME-005 has it, in the system's directories only) or a path. Without a logo that can be shown there is the name alone. Without a name it is "stormdesk", with stormdesk's mark. |
| THEME-011 | MUST | M1 | The pointer is 32 logical px large, drawn for the output's scale. `appearance.pointer-size` makes it small (24), medium (32), large (48), largest (64) or huge (96) at once; the shell tells the compositor. (#125) |
| THEME-012 | MUST | M1 | `appearance.text-size` (small, normal, large, larger, largest) makes all text of the desktop 0.9, 1, 1.15, 1.3 or 1.5 times as large at once: the panel, the menus, title bars, Settings and the terminal; rows, fields and buttons grow with it. The greeter and the boot screen are before a user and keep the usual size. Other toolkits' windows do not follow it yet. (#129) |
| THEME-013 | MUST | M1 | `appearance.font` is the family of the desktop's text, by its name: the panel, the menus, title bars, Settings and the terminal's menu follow at once. Empty, or not installed, it is the theme's (THEME-001). The Appearance page offers the installed families that have the Latin letters. The greeter and the boot screen keep the theme's. (#129) |
| THEME-009 | MUST | M1 | Every stormdesk window follows `appearance.color-scheme` from settingsd, at start and at each change, without a restart. (#81) |

**THEME-005-a** — Given an icon name, then its picture is looked for in the stormdesk theme, then in
`hicolor`, then loose beside the themes and in `/usr/share/pixmaps`, in the user's directories before the
system's. In a theme a directory for the size wins, then the next larger, then the next smaller. SVG and
PNG are read.
**THEME-005-b** — Given an app whose icon is missing or cannot be read, then it shows the
`application-x-executable` icon.
**THEME-010-a** — Given an os-release file, then its values are read as a shell reads them; with one of the two
names it is the name; with neither it is "stormdesk".
**THEME-010-b** — Given a logo by name or by path, then it is found; given one that is missing or no picture, then
there is none and the name stays.
**THEME-010-c** — Given a machine whose os-release has a name and a logo, then the logo is on the boot screen from
the initramfs on, on the one after it, and on the greeter. (`cargo xtask drm-test`)
**THEME-007-a** — Given a session, when high contrast is set, then the panel and open windows change without a restart.
(`cargo xtask drm-test`)
**THEME-013-a** — Given a session, when another font is set, then the panel's text is drawn in it, and with none set in the
theme's again. (`cargo xtask drm-test`)
**THEME-012-a** — Given Settings on the Appearance page, when "Largest" is chosen as the text size, then the page, the
panel and its menu have text of 1.5 times the size, without a restart. (`cargo xtask drm-test`)
**THEME-008-a** — Given any output size, then the background is the same each time it is computed, the
light one is lighter than the dark one everywhere, and neighbouring pixels away from a wave's crest
differ by at most 3 of 255 in each colour.
