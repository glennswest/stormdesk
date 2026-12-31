# ADR-0014: The boot screen and the log are tabs of the login daemon, on terminals of their own

Status: Accepted

## Context
#82 asks for one graphical display from early boot to the desktop: a checklist, the log, a login and three
more logins, reached as virtual terminals are. ADR-0013 has a root daemon that runs a greeter on our
compositor on one virtual terminal; COMP-021 lets compositors on several terminals share the display.

## Decision
- **Each tab is a virtual terminal with a compositor of its own**, all started by `stormdesk-login --tabs`.
  Nothing new switches between them: the kernel does, as between sessions. A compositor may ask for a
  terminal only while its own is shown, so that nothing in the background takes the display.
- **The boot screen and the log are the greeter program** with another window, by the terminal it is on. It
  is the same unprivileged user on the same socket, asking two more things: the stages and the log.
- **The daemon reads both.** The stages come from init's file, not its socket: the file exists from the
  initramfs on and holds all of what is shown. The log is the kernel's records, and the journal's through
  `journalctl` where there is one.
- **Tabs that nobody looks at cost nothing**: the log's display and logins 4 to 6 start when first shown.
- **A user is logged in once.** Two sessions of one user would share a runtime directory, so the second is
  refused with the keys that lead to the first (LOGIN-012). The bar is only on the boot screen and the log (#109).

## Consequences
- Whoever is at the display can read the log without logging in, as the owner asked for in #82. A machine
  where that is not wanted runs `stormdesk-login` without `--tabs`.
- Before the daemon runs, ADR-0015 has the display.
- On a machine without virtual terminals there are no tabs.
- Going from one tab to another may show the terminal between them for a moment, but not from the boot screen to the first
  login (BOOT-010).
