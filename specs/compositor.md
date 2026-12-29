# Compositor — Spec

Prefix: COMP · Phase: M1–M2

## Purpose
Display windows, route input, and enforce window-management policy for a traditional desktop.

## Standards
- Wayland core; xdg-shell (stable); wlr-layer-shell-unstable-v1; xdg-decoration-unstable-v1;
  ext-foreign-toplevel-list-v1; wlr-foreign-toplevel-management-unstable-v1; ext-session-lock-v1;
  ext-idle-notify-v1; ext-image-copy-capture-v1; xdg-activation-v1; fractional-scale-v1;
  cursor-shape-v1; viewporter; linux-dmabuf-v1; presentation-time; primary-selection-unstable-v1; text-input-unstable-v3;
  input-method-unstable-v2.
- XWayland for X11 clients.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| COMP-001 | MUST | M1 | Run nested (a window on another Wayland session, ADR-0010), on bare metal (DRM/KMS, ADR-0012), and headless (tests). Headless, the output can be captured as an image: every surface's current buffer composited in stacking order. On bare metal every connected monitor is an output, on every display device of the seat, named by its connector and known by its EDID (COMP-015); it starts in its preferred mode, a headset is left alone, and a machine with no usable display device is an error at start. An output is drawn only when something changed, at most once per refresh, and clients get their frame callbacks once the frame is shown. Input is COMP-022's; a device that reports absolute positions covers the output udev's `WL_OUTPUT` names (where udev keeps records), else the whole desktop (pointers) or the primary output (touch). Named cursors come from `XCURSOR_THEME`, `XCURSOR_SIZE` and `XCURSOR_PATH`, by default stormdesk's own theme at 24 px, with a plain arrow where the theme has none (#6, ADR-0011). It needs no C library, seat manager or udev: display and input devices are found in the system and opened by the compositor itself, whose user has the rights to them; one that may not be opened yet is tried again for 5 s (#83, ADR-0012). |
| COMP-002 | MUST | M1 | Multiple outputs with independent mode, scale (incl. fractional) and position; hotplug without restart. Each output has its own usable area and layer surfaces; a layer surface whose client names no output goes on the primary and follows it. Every surface is told the scale of the output it is mostly on. Windows follow their output when the arrangement moves it; a window on an unplugged output moves to the primary at the same place relative to the output's top left, and a window left outside every output after a scale, mode or arrangement change is brought onto the output it overlaps most, and asked to fit its usable area where it is larger, down to its own least size (#129). Modes are any size (8K included): buffers are sized from the logical size × scale. (#7) |
| COMP-003 | MUST | M1 | Server-side decorations by default: title, minimize, maximize, close, drawn from theme tokens. Honour client-side when the client requests it. Offered through xdg-decoration: a window that binds it and asks for nothing, or for server-side, gets a 32 px title bar above its content (the title, in the middle or on a narrow window at the left, then 40 px wide minimize, maximize or restore, and close buttons at the right); the bar is surface-2 while the window is active and surface-1 otherwise, a hovered button has a round patch of surface-3, a hovered close button of the error colour. Dragging the title moves the window, a double-click on it maximizes or restores it. A window that asks for client-side, or does not use the protocol, draws its own. |
| COMP-004 | MUST | M1 | New windows open centred on the output under the pointer, cascaded by 32 logical px if the spot is taken, never off-screen. One larger than the usable area is asked to fit it, down to its own least size (#125). |
| COMP-005 | MUST | M1 | Click-to-focus; focused window raised. Focus never moves to a window the user did not act on, except via xdg-activation tokens. A program started from the shell gets such a token, so its first window takes focus. |
| COMP-006 | MUST | M1 | Move with title-bar drag or Super+drag; resize from 8 px borders or Super+right-drag. |
| COMP-007 | MUST | M1 | Maximize via title double-click, button, or Super+Up; restore restores previous geometry. |
| COMP-008 | MUST | M1 | Minimize hides the window; restorable from the window list. |
| COMP-009 | MUST | M1 | Launch and supervise the shell; restart it on exit with backoff 0.5 s, 1 s, 2 s, max 10 s. |
| COMP-010 | MUST | M1 | Layer-shell surfaces reserve exclusive zones; maximized windows respect them. |
| COMP-011 | MUST | M1 | Expose toplevels via foreign-toplevel protocols to the privileged shell client only. |
| COMP-012 | MUST | M1 | XWayland started lazily on first X11 client. |
| COMP-013 | SHOULD | M2 | Open/close/minimize animations ≤ 200 ms, disabled when the reduce-motion setting is on (`appearance.reduce-motion`). On a display, a window or menu that comes, goes, is minimized or restored fades in 150 ms from what was there to what is there now, fast at first; the cursor does not fade, and input goes where it will without waiting. Nested and headless, nothing fades. |
| COMP-014 | MUST | M2 | Keyboard shortcuts configurable through settingsd; defaults in `settings.md`. |
| COMP-015 | MUST | M1 | Outputs form one desktop laid out by the display arrangement: the pointer crosses where outputs share an edge and stops at outer edges; windows, moves and drag-and-drop pass between outputs. The arrangement (position, scale, mode, primary per monitor, keyed by the monitor's identity) comes from the user's saved arrangement for the connected monitors, else the administrator's default, else side by side left to right in connector order (#7). |
| COMP-016 | MUST | M1 | Clipboard and primary selection (wl_data_device, primary-selection): a client with keyboard focus sets them; only the focused client is offered them, so another client's copy is read when it pastes. (#69) |
| COMP-017 | MUST | M1 | Input methods (text-input-v3, input-method-v2): one client at a time is the seat's input method; it composes and commits text into the focused client's text field, seeing that field's surrounding text, cursor and content type, and passwords are marked hidden and sensitive. (#70) Only the input method the compositor launched (`--input-method PROGRAM`, restarted like the shell) is offered input-method-v2; other clients are not. (#75) |
| COMP-018 | MUST | M1 | The compositor offers no server-side decorations, so a window without `no-frame` draws its own frame: borders that resize it, a title bar that shows the window's title in the theme's font and text colours (#77) and moves it (a double click maximizes, a right click opens the window menu), and close, maximize and minimize buttons. The window's geometry takes in the frame. A panel never has one. (#71) |
| COMP-019 | MUST | M1 | Scales: every surface is told the output's scale, fractional ones included (fractional-scale-v1), and is shown at its logical size through a viewport; a client draws scale × logical pixels. Touch: the seat has a touch device, and a tap reaches the surface under it as a press and release. (#72) |
| COMP-020 | MUST | M1 | Cursors and drag-and-drop: a client sets the pointer's cursor by name (cursor-shape-v1) or as an image surface. A drag (wl_data_device) carries text and file lists from one client's surface to another's, which may accept a copy, a move or a link; the source hears which. (#73) On a compositor without cursor-shape-v1, stormdesk's windows show named cursors from the user's cursor theme, or a plain arrow of their own where the theme has none. (#76) |
| COMP-021 | MUST | M1 | On bare metal, Ctrl+Alt+F1 to F12 switch to that virtual terminal. While another is shown the compositor draws nothing and reads no input; its clients keep running. When it is shown again, its outputs are back as they were, with monitors plugged in or out meanwhile taken into account. (#6) The compositor holds the virtual terminal it was started on, or the one `XDG_VTNR` names; a machine without virtual terminals is always its own. Asked to end (SIGTERM, SIGINT, SIGHUP), it gives the terminal back as text. (#83) |
| COMP-022 | MUST | M1 | Input on bare metal comes from the kernel's event devices, plugged in and out while it runs: keyboards with their lights, mice, touchpads, touch screens and absolute pointers; drawing tablets and game controllers are left to applications. A mouse moves the pointer count for pixel at a careful pace and up to 2.5 times as far when swept; a wheel notch scrolls 15 logical px. On a touchpad one finger points; two scroll, only along the axes they move on, and the client hears when they lift; pressing the pad is the left button with one finger, the right with two, the middle with three; another finger can drag while one presses; fingers that land within 300 ms of typing do nothing until they lift. An absolute pointer that has been used shows where it is from the start, not only once it moves (#100). What is held on a device is let go when the device goes or another terminal is shown, and what the kernel says it lost is made up for from the device's present state. (#83) |
| COMP-023 | MUST | M1 | A window that asks to be fullscreen fills its output, without a title bar, above the panel, and takes no move or resize; only overlay surfaces show above it. When it no longer asks, it is back where it was, maximized if it was. One that asks while there is no output fills the first that comes. While another window is on top of it, the panel shows. |
| COMP-024 | MUST | M1 | Depth: a window the compositor frames casts the theme's shadow (THEME-001) on what is below, elevation 3 while it is active and 2 otherwise, and the top corners of its title bar are rounded by the theme's largest radius. A maximized or fullscreen window has neither. Behind everything is the theme's background (THEME-008). Title bars and background are light or dark as the shell tells the compositor (`appearance.color-scheme`); without a shell they are light. (#81) |
| COMP-025 | MUST | M1 | A monitor on bare metal starts at the scale that suits its size: the one of 1, 1.25, 1.5, 1.75, 2, 2.5 and 3 that brings its pixels an inch, from the millimetres its connector gives, nearest to 108. It is 1 below 130 pixels an inch, and where the size is missing, only a shape (160 × 90 mm) or not that of square pixels; no scale leaves less than 800 × 600 logical px. The panel, menus, windows, title bars, text and the pointer follow it, and so do the boot screen and the greeter. A scale saved in a display arrangement (COMP-015, SET-006) goes before it. (#125) |
| COMP-027 | MUST | M1 | Super+P uses the connected monitors in the next way, at once: extended (each a part of the desktop, as at the start), mirrored, only the external ones, only the machine's own (eDP, LVDS or DSI), and extended again; without a monitor of the machine's own, or without another, only those ways there are. Mirrored, the desktop is the machine's own monitor's (else the first's), and every other one draws it sharp in its own mode, as large as it fits, with black beside it. A monitor that is not used is turned off. Those that are used are arranged as if the others were not connected (COMP-015). The choice is remembered for exactly these monitors, by their identity, in the user's arrangements file, and used again when they are connected again; an administrator's default may have one too. Monitors with no choice are extended. After Super+P the desktop says for 2 s, in the middle of every output, which way it is now, also where there is only one screen. (#130) |
| COMP-028 | MUST | M1 | Where the user chose it (`mouse.find-with-ctrl`, off), Ctrl pressed and let go with nothing in between shows where the pointer is: a ring around it, for 1 s, that goes with it. (#129) |
| COMP-029 | MUST | M1 | The picture on a monitor can be turned a quarter to the left or the right, or upside down, for one that does not stand upright: `rotation` (`left`, `right`, `upside-down`) in its display arrangement (COMP-015), or by output management. The output has its turned size in the desktop, and a touch screen on it follows. A monitor that mirrors another is not turned. (#129) |
| COMP-026 | MUST | M1 | How mice and touchpads behave is the user's choice, applied at once to every device in use and those plugged in later; the shell tells the compositor. `mouse.speed` and `touchpad.speed` (slowest, slow, normal, fast, fastest) move the pointer 0.5, 0.75, 1, 1.5 or 2 times as far; without `mouse.acceleration` a swept mouse goes no further than a slow one; `mouse.left-handed` exchanges a mouse's left and right buttons, not a touchpad's. `touchpad.tap-to-click` (on, also at the login): a touch of at most 200 ms in which no finger goes further than 1.5 mm clicks as a press of the pad with as many fingers does. `touchpad.natural-scroll`: the content goes with the fingers. `touchpad.ignore-while-typing` is COMP-022's rest after a key. A finger that lands within 200 ms after a one-finger tap drags: the left button stays down until it lifts, and a second tap is a second click; the click of a single tap ends after those 200 ms. (#91, #129) |

## Client errors
A client request that the protocol makes an error is answered with that error for that client;
it never stops the compositor. Smithay 0.7.0 panics on two (#59): a `wl_shm_pool.resize` to 0 or
less, and a `wl_subsurface.place_above`/`place_below` naming the subsurface itself. The compositor
answers those with `wl_shm.invalid_fd` and `wl_subsurface.bad_surface` before Smithay sees them.

A client that uses an output it was told of just before the monitor went is not at fault: the
output is no longer offered but can still be bound for 30 s, and a layer surface put on it is
closed (#88).

## Acceptance tests
**COMP-002-d** — Given a client that was told of two outputs, when the second is unplugged before the
client binds it, then the client gets no protocol error, and a layer surface it puts there is closed.
**COMP-001-a** — Given the compositor nested in a host session, when a client maps a window, then
the host's window shows it and the client gets frame callbacks; a click and a key on the host
window reach the client, which takes focus.
**COMP-001-b** — Given the compositor on a display device of a virtual machine, with the shell
and a client's window, then the display shows the panel, the window and its title bar; the pointer is
shown where it is moved to; a click and a key reach the client, which takes focus; when a second
display device is added, its monitor becomes an output without a restart, and the monitor and the
device can be removed again while the rest keeps working.
(`cargo xtask drm-test`)
**COMP-024-a** — Given a window the compositor frames, then what an output shows has its shadow
directly below its title bar and the background last; when it is maximized the shadow is gone.
**COMP-024-b** — Given a running session, when the shell says the colour scheme is dark, then title bars
and background are dark; when the shell ends, they are light until it says so again.
**COMP-023-a** — Given the panel and a window, when the window asks to be fullscreen, then it has the
output's size at its corner and covers the panel, and a click at the bottom reaches it; when it stops,
it is where it was.
**COMP-023-b** — Given no output, when a window asks to be fullscreen or maximized and an output comes, then
the window has that output's size at its corner; when that one goes and another comes, it has the other's.
**COMP-001-c** — Given a kernel whose vDSO has no clock in it, when the compositor reads the time, for
input or for a drag, then it gets it by the system call and keeps running (#108).
**COMP-021-a** — Given Ctrl and Alt held, when F2 is pressed, then the compositor asks the seat for
virtual terminal 2 and no client sees the key; F2 alone goes to the focused client.
**COMP-021-b** — Given the compositor on a virtual terminal, when the user switches to another and
back, then the display shows the other terminal, then the desktop as it was, and a click reaches the
client again. (`cargo xtask drm-test`)
**COMP-021-c** — Given the compositor on a virtual terminal, when it is sent SIGTERM, then it ends,
the terminal shows text and the kernel answers Alt+F2 on it. (`cargo xtask drm-test`)
**COMP-022-a** — Given two fingers on a touchpad, when they move 2 mm down, then the client gets a
finger scroll of 20 logical px down and none across, and a stop when one lifts.
**COMP-022-b** — Given a held key, when its keyboard is unplugged, then the key is released.
**COMP-022-c** — Given an absolute pointer over a button, when a new compositor starts and the pointer is
pressed without a move, then the button is pressed. One that nobody has used leaves the pointer alone.
(`cargo xtask drm-test`)
**COMP-026-a** — Given a touchpad, when two fingers touch it for 50 ms and stay where they are, then the right
button is clicked; a touch that is long, goes somewhere, scrolls or lands while typing clicks nothing.
**COMP-026-b** — Given a mouse whose left button is down, when the user chooses left-handed, then that button is
let go as the left one, and the next press of it is the right one.
**COMP-026-c** — Given natural scrolling, when two fingers move 2 mm down, then the client gets a scroll of 20
logical px up.
**COMP-027-a** — Given a laptop with a second monitor and a window there, when Super+P is pressed until only the
laptop's own is used, then the window is on it; when only the second is used and it is unplugged, then the desktop is
on the laptop's own again.
**COMP-027-b** — Given two monitors, when Super+P is pressed, then the second shows what the first does; pressed again, it
has a part of the desktop of its own. (`cargo xtask drm-test`)
**COMP-027-c** — Given a laptop and a second monitor, used alone by Super+P, when it is unplugged and plugged in again,
or the session starts again with both, then only the second is used; with another monitor, both are.
**COMP-026-d** — Given a touchpad, when a finger taps, lands again within 200 ms and moves, then what is under the
pointer is dragged until the finger lifts; when it taps again instead, then it is a double click.
**COMP-029-a** — Given a picture turned left, then its top left is at the monitor's bottom left, for all of it and for a
part that changes; a finger there is at the desktop's top left.
**COMP-029-b** — Given a session, when an arrangement that turns the picture is saved, then the panel is at the turned
bottom without a restart. (`cargo xtask drm-test`)
**COMP-029-c** — Given a window 1600 wide on an output of 1920 × 1080, when the picture is turned left, then the output is
1080 × 1920 and the window is asked to be 1080 wide.
**COMP-028-a** — Given that choice, when Ctrl is pressed and let go, then a ring is around the pointer for 1 s; when
Ctrl was held for a shortcut or a click, then there is none.
**COMP-027-d** — Given a laptop with a second monitor, when Super+P is pressed, then "Mirrored" is in the middle of the
desktop, and gone after 2 s.
**COMP-025-a** — Given a monitor of 1800 × 1200 pixels and 21 × 14 cm, then its scale is 2; one of 1920 × 1080 with
24 inches has 1, and so has one that gives no size.
**COMP-025-b** — Given a machine with such a small monitor, when it starts, then the greeter, the panel, the menu, the
terminal and the pointer are twice as large by themselves. (`cargo xtask drm-test`)
**COMP-004-b** — Given a 900 × 560 usable area, when a client maps a window of 1000 × 700, then it is asked for a size
that fits.
**COMP-004-a** — Given an empty output, when a client maps a 800×600 window, then it is centred on the
output under the pointer.
**COMP-005-a** — Given two overlapping windows and focus on neither, when the user clicks the
lower one, then it has keyboard focus and is on top; a window opened after that does not take focus.
**COMP-005-b** — Given window A focused by a click, when A passes B an activation token asked for
with that click's serial, then B takes focus; a token asked for without a serial, or with the serial
of an older click, moves nothing.
**COMP-006-a** — Given an 800×600 window, when the user Super+drags it by (100, 50), then it moves by
(100, 50) and the client sees no press; when the user drags its left border 50 px left, then its
right edge stays put and it is 50 px wider.
**COMP-003-a** — Given a window that leaves its frame to the compositor, then its geometry is its
content with the title bar above; a drag on the title moves it, a double-click maximizes it (the bar
stays, the content fills the rest), the maximize button restores it, minimize hides it and close
closes it; a window that asks for no frame gets none.
**COMP-007-a** — Given a focused window, when the user presses Super+Up, then it fills the usable
area; Super+Down, or its unmaximize request, restores the geometry it had before.
**COMP-008-a** — Given a focused window, when it is minimized, then it is not shown and nothing has
focus; when the window list activates it, then it is shown where it was, focused and on top.
**COMP-009-a** — Given a running session with two client windows, when the shell process is killed,
then a new shell appears within 2 s and both windows remain mapped with unchanged geometry.
**COMP-010-a** — Given a 40 px bottom panel with exclusive zone, when a window is maximized, then its
height equals output height minus 40 logical px.
**COMP-013-a** — Given a window that opens or closes, then part of the way through 150 ms its place shows a
mix of before and after and at the end only what is there now; one that comes back meanwhile goes on from
what is seen. With reduced motion the change is at once.
**COMP-010-b** — Given a pointer at rest, when a layer surface appears under it or goes away, then a click
without a movement goes to what is under the pointer now.
**COMP-002-a** — Given a window on a second output, when that output is unplugged, then the
window is on the first output at the same place relative to its top left, and the pointer is on
an output.
**COMP-002-b** — Given a Slint window on a scale-1 output, when it is dragged onto a scale-2
output, it commits a buffer of twice its logical size; when that output is unplugged it is back
on the first at scale 1.
**COMP-002-c** — Given a 1280×800 output and a window at its bottom right, when the scale becomes
1.5 (854×534 logical), the window lies wholly on the output.
**COMP-015-a** — Given two 1920×1080 outputs arranged side by side, when the pointer moves right
past the first output's right edge, then it is on the second output; past the second's right edge,
it stays at that edge.
**COMP-015-b** — Given two outputs side by side, when a window is dragged by its move grab from
the first to the second, then it is shown on the second output with its size unchanged.
**COMP-015-c** — Given an administrator default that puts the second monitor above the first, when
both are connected and the user has no saved arrangement, then the second output is above.
**COMP-016-a** — Given a focused Slint window with text, when the user selects all and presses
Ctrl+C, then the clipboard holds the text; when the clipboard holds other text and the user presses
Ctrl+V, the window receives it. A double-click on a word makes it the primary selection, and a
middle click pastes the primary selection.
**COMP-017-a** — Given a focused Slint text field holding "pasted middle" with the cursor at its
end, when an input method registers, then it is activated with that text and cursor; when it
composes "ka" and then deletes the 7 bytes before the cursor and commits "か", the field holds
"pastedか".
**COMP-018-a** — Given a 300×200 Slint window on our compositor, its geometry is 308×232 with the
content 4 px in from the left and 28 px down; dragging its title bar 100 px right and 50 px down moves
it there, and a click on its close button closes it.
**COMP-019-a** — Given a mapped Slint window and the output's scale set to 1.5, the window commits
a 450×300 buffer shown at 300×200. A tap on its click area counts as one click.
**COMP-020-a** — Given a Slint window with an image cursor on its click area, the pointer over it
shows a 16×16 image; over its text field the `text` shape. Text dragged from its drag area to a
second window's drop area is dropped there as "dragged", through one compositor drag, and the
source hears it was copied.
**COMP-017-b** — Given a client of a process the compositor did not launch as the input method,
it is not offered the input method manager, while text input is offered to it; once the process is
allowed it is offered, and once forgotten it is not. A process launched with `--input-method` is
the one allowed.
**COMP-018-b** — Given a framed Slint window titled "platform test", its title bar left of the
buttons shows light text on the dark bar.
**COMP-020-b** — Given a compositor that offers no cursor-shape-v1, when the pointer enters a Slint
window whose cursor is `text`, the pointer shows an image, not the compositor's named default.

## Display arrangements (COMP-015)

The compositor reads the user's saved arrangements from `$XDG_CONFIG_HOME/stormdesk/displays.toml`
(`~/.config/stormdesk/displays.toml` when it is unset) and the administrator's defaults from
`/etc/stormdesk/displays.toml`, at start and again whenever either changes (it looks once a
second). A file that is missing holds none; a file that cannot be
read or parsed is logged and not used, so the desktop starts side by side rather than not at all.
Both files have the same form:

```toml
[[arrangement]]
[[arrangement.monitor]]
identity = "Maker Model 1234"   # make, model and serial; or connector = "DP-1"
x = 0                           # logical px
y = 0
scale = 1.5                     # optional; the monitor's own otherwise
width = 3840                    # optional mode, used if the monitor offers it
height = 2160
refresh = 60000                 # optional, millihertz; with a mode
rotation = "left"               # optional: left, right or upside-down (COMP-029)
primary = true                  # optional; the first monitor otherwise
```

An arrangement applies when it names exactly the connected monitors that are used (COMP-027).

How a set of monitors is used stands beside the arrangements. The compositor writes it on Super+P, and the
Displays page when the user chooses there; both leave the rest of the file as it is.

```toml
[[screens]]
monitors = ["DP-2", "Maker Model 1234"]   # identities, or connectors of those without one; sorted
show = "mirror"                           # extend, mirror, external or built-in
```

Clients see and change the monitors through wlr-output-management (version 3): each monitor is a
head with its connector, make, model and serial, its modes, and its current mode, position and
scale. A configuration applied there is used ahead of the user's saved arrangements until the
files are read again; it cannot turn a monitor on or off or rotate it (such a configuration fails). A
monitor that is not used, or mirrors another, is a head that is off.
Which monitor is primary is not part of the protocol: it comes from the files. A scale or mode set
by the backend's command line holds until the connected monitors or the files change.
