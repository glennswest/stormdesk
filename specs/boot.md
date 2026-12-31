# Boot screen — Spec

Prefix: BOOT · Phase: M1

## Purpose
From the moment the desktop's programs can run until somebody logs in, the display shows how far the
machine is, in plain words, and not the text of a starting system (#82, ADR-0014). An administrator has
the log one key away.

## Standards
- The boot stages that init writes to `/run/boot-status`: one line of JSON per stage, as rustysd's
  `docs/protocols.md` describes.
- The kernel's log records (`/dev/kmsg`, Linux `Documentation/ABI/testing/dev-kmsg`), and the journal's
  JSON format.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| BOOT-001 | MUST | M1 | `stormdesk-login --tabs` gives the display six tabs, each a virtual terminal: 1 the boot screen, 2 the log, 3 to 6 logins of their own. Ctrl+Alt+F1 to F6 go to them, and so does a click on the bar at the top of the boot screen and the log. A greeter and a session have the whole display, without the bar. (#109) |
| BOOT-002 | MUST | M1 | The boot screen shows the operating system's logo and name (THEME-010), one progress bar and the stages that init reports, of *Hardware*, *Storage*, *Network*, *System services* and *Desktop*, in that order. Each is waiting, working, done or failed. *Desktop* is done when the first login is ready. A change shows within half a second. |
| BOOT-003 | MUST | M1 | A stage that failed has init's sentence saying why, and there are buttons to the log and, once it is ready, to the login. |
| BOOT-004 | MUST | M1 | When no stage has failed and the login is ready, the display goes from the boot screen to tab 3 by itself, once, unless the user has gone to another tab before. After a failure it stays until the user goes on or the failure is mended. |
| BOOT-005 | MUST | M1 | The first login starts when no stage but *Desktop* is waiting or working, when its tab is shown, or after 60 s, whichever is first. The log and the other logins start when they are first shown. |
| BOOT-006 | MUST | M1 | The log shows the kernel's messages and the journal's together, live, the newest at the bottom, with the time since the start, who said it and the text. It can be limited to errors, warnings or information, and to lines with a text in them. The wheel, Page Up, Page Down, Home and End scroll; while scrolled up, new lines do not move what is shown. The last 5,000 lines are kept. A message that is in both logs shows once. |
| BOOT-007 | MUST | M1 | What a log line holds is shown as text only: a terminal's control sequences, such as colours, are left out, other control characters become spaces, and a line longer than 1,000 characters is cut. |
| BOOT-008 | MUST | M1 | The greeter's package has a unit for init that starts `stormdesk-login --tabs` with `graphical.target`, in the stage *Desktop*, so that a machine with the package boots to the boot screen and the login. No other login is started on the terminals of the tabs. The unit also has the name `display-manager.service`, from the installation of the package on. |
| BOOT-009 | MUST | M1 | `stormdesk-early` shows the boot screen from the initramfs on, before `stormdesk-login` runs, without the bar and the buttons. It draws on every monitor of every display device, in the mode the compositor chooses, also on one that is connected later, and on the firmware's framebuffer while there is no device; it goes on when a driver takes the display over and when the root directory changes. |
| BOOT-010 | MUST | M1 | `stormdesk-login --tabs` takes the display over from it. The picture stays until the first tab's is there: the monitor is not turned off and nothing else is shown between. Only where that tab has shown nothing after 30 s is it given up. The same is so when the display goes from the boot screen to the first login by itself: the boot screen's picture stays until the login's is there, or, with an automatic login, the desktop's. |

## Acceptance tests
**BOOT-001-a** — Given a machine that starts `stormdesk-login --tabs`, when a stage fails, then the boot
screen shows it and stays; Ctrl+Alt+F2 leads to the log and a click on the first tab back; when the failure
is mended, the login shows by itself; while one user is logged in, Ctrl+Alt+F4 leads to another greeter and
Ctrl+Alt+F3 back to the session. (`cargo xtask drm-test`)
**BOOT-002-a** — Given a status file with stages in another order, one unknown and one line that is not
JSON, then the known stages show in their order.
**BOOT-005-a** — Given stages that are done or failed, then the login starts; given one that is working,
then not.
**BOOT-006-a** — Given lines of several levels, when the log is limited to warnings and to a text, then only
the lines that are both show; given it is scrolled up when a line comes, then the same lines still show.
**BOOT-006-b** — Given an init that writes a message to the kernel's log and the journal, then it shows once; given
the same message twice in one of them, then twice.
**BOOT-007-a** — Given a line with an escape sequence, then nothing of it shows, and the text around it does.
**BOOT-009-a** — Given an initramfs that starts `stormdesk-early`, then the boot screen shows before the root
file system is mounted, and a stage that fails after the change of the root directory shows on it.
**BOOT-009-b** — Given two display devices, then the boot screen shows on both.
**BOOT-009-c** — Given a display device with one of two monitors connected, when the other is connected, taken
away and connected again, then the boot screen is drawn on it each time.
**BOOT-009-d** — Given a machine that UEFI firmware started, where the kernel has only its simple driver for the
firmware's framebuffer, then the boot screen shows; when the display's own driver comes, then it still shows.
**BOOT-009-e** — Given no display device and a framebuffer of 32 or 16 bits a pixel with room after each row, then
the boot screen is in it and the room is left alone; when a stage fails, then the picture changes.
**BOOT-010-a** — Given that screen, when `stormdesk-login --tabs` starts, then every picture taken of the
display until the tabs are there has the boot screen on it.
**BOOT-010-b** — Given a boot without a failure, then every picture taken of the display from the boot screen to
the login has one of the two on it; given an automatic login, then none is black.

## Out of scope
- Showing anything before the initramfs starts programs.
- The serial console, which keeps init's own text.
