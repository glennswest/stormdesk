# Session — Spec

Prefix: SESS · Phase: M1–M3

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| SESS-001 | MUST | M1 | A `stormdesk.desktop` Wayland session file, and `stormdesk-login` (LOGIN-007), start `stormdesk-session`. |
| SESS-002 | MUST | M1 | Session starts, in order: settingsd, compositor (which starts the shell), notifyd, XDG autostart entries; settingsd and notifyd are systemd user units when the user has a systemd manager, which starts them again when they fail; otherwise the session starts them and does so itself. The compositor is always the session's own process, as it needs the login session's terminal. It uses the message bus it was given, else one that answers on `$XDG_RUNTIME_DIR/bus`, else starts its own there (SESS-008); if that fails it goes without the two services that need one. |
| SESS-003 | MUST | M1 | Exports WAYLAND_DISPLAY, XDG_CURRENT_DESKTOP=stormdesk, XDG_SESSION_TYPE=wayland to everything it starts, and to the activation environment of a message bus that it was given. |
| SESS-004 | MUST | M1 | Log out: ask clients to close (with a 10 s grace and a list of apps blocking, each leading to its window, with "Log out anyway" and "Stay logged in"; closing the list, or going to a window from it, stays logged in too), then stop services in reverse order. In the panel's menu. The session also ends when the compositor does. |
| SESS-005 | MUST | M1 | Shut down and Restart in the panel's menu, asked about once more (Cancel, Restart, Shut down; Esc cancels, Enter shuts down): the session ends as with Log out (SESS-004, the list then has "Shut down anyway" or "Restart anyway"), and `stormdesk-login` then runs the system's `poweroff` or `reboot`. The compositor and the session say it by their exit code: 0 log in again, 80 restart, 81 shut down. They are offered only in a session whose starter says it does this (`STORMDESK_ENDS_MACHINE=1`). (#109) |
| SESS-009 | MUST | M3 | Suspend, and inhibitors respected and shown. |
| SESS-006 | MUST | M3 | Screen lock via ext-session-lock; lock on suspend and after idle (setting). |
| SESS-008 | MUST | M1 | `stormdesk-bus --socket PATH` is a D-Bus message bus for one user's session (ADR-0018): it lets in only the user it runs as, carries calls, signals and file descriptors between programs, and hands out names. It starts no services by name: a call to a name nobody has is answered with the error for that. It takes the place of a socket nobody listens on, and removes its own when it is asked to end. |
| SESS-007 | MUST | M3 | Portal backend for screenshot, screencast, settings, file chooser (delegated to a GTK/Qt backend initially). |
| SESS-010 | MUST | M1 | `stormdesk-open FILE\|URL…` opens each with its default application, for any program to call. A file's type is what the shared MIME database says of its name, else what its first bytes show; a URL's is `x-scheme-handler/<scheme>`. The application is the first that is installed of: the default in the `mimeapps.list` files (each directory's `stormdesk-mimeapps.list` before its plain one, the user's before the system's), what they add, then an entry with the type in `MimeType`; for a type nobody opens, what it is a kind of. The activation token it was given goes along (COMP-005). It never runs what it is given: a program or script is a file like any other. No list is stormdesk's own; packages bring theirs. (#136) |

## Acceptance tests
**SESS-001-a** — Given a user's login session on a virtual machine's display, when `stormdesk-session`
starts, then the panel and an autostart entry's window show, the services are active units with the
session's environment, an entry for another desktop is not started; and after Log out the units are
inactive and the environment is gone. (`cargo xtask drm-test`)
**SESS-002-a** — Given a session with stand-ins for its programs, then they start in order, the ones
after the compositor with its `WAYLAND_DISPLAY`, and stop in reverse order when it ends.
**SESS-002-b** — Given a systemd user manager, then settingsd is started as a unit before the
compositor and `stormdesk-session.target` after it, both are stopped in reverse order, and the
session's variables are given to the manager and taken back.
**SESS-002-c** — Given no manager, when notifyd fails, then it is started again; when the session is
told to end (SIGTERM), then everything it started ends.
**SESS-002-d** — Given a session without a message bus, then `stormdesk-bus` is started first, its address
is in the environment of the services, and it ends with the session.
**SESS-008-a** — Given two programs on the bus, when one calls the other, then it gets the answer and the
signal; a name that is taken is not given out again; when its owner ends, the other program is told.
**SESS-008-b** — Given the bus, when it is sent SIGTERM, then it ends and its socket is gone.
**SESS-005-a** — Given a session that can end the machine, when Shut down is chosen in the menu, then it asks;
Esc closes it and nothing ends; Enter asks the windows to close, and "Shut down anyway" ends the session
with a window still open and shuts down too. Elsewhere the menu does not offer it.
**SESS-005-b** — Given a login with `stormdesk-login`, when the user shuts down from the menu, then the machine
is off. (`cargo xtask drm-test`)
**SESS-010-a** — Given a list that names an application for a type, when a file of it or a URL is opened, then that application
gets it, as a URL or a path as its entry asks, whatever characters are in the name; the user's own list comes first.
**SESS-010-b** — Given lists that set, add and remove applications, then the choice is the first by the specification's order whose
program is there.
**SESS-010-c** — Given a missing file, a URL nobody opens or a program, then nothing is run and the exit code says which it is.
**SESS-004-a** — Given two windows, when the user logs out and both close, then the compositor ends.
**SESS-004-b** — Given a window that does not close, then after 10 s the shell hears which it is; the
session goes on until the user forces it.
**SESS-004-c** — Given the list of windows still open, when it is closed with Esc or a click
elsewhere, a window is chosen from it, or the shell ends, then the user stays logged in, and closing
the last window later does not log out.
