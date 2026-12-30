# ADR-0019: The automatic login goes through PAM, in a process of its own

Status: Accepted; "Logins with a password stay as they are" is replaced by ADR-0020

## Context
The owner wants a machine that starts to a user's desktop without a password being asked for or stored (#132).
ADR-0013 left PAM out, because it loads C modules into the process that holds root. StormCOS Lite now has a PAM
library in Rust with its modules built in, which loads nothing and reads the usual stacks in `/etc/pam.d`.

## Decision
- The automatic login uses the PAM service `stormdesk-autologin`, whose file is in the greeter's package. The
  administrator's rules for accounts and sessions (expiry, `nologin`, limits) count there. Its `auth` part asks
  nothing and refuses root; `stormdesk-login` refuses root itself as well.
- PAM does not run in the daemon, and this repository does not link the library, whose source is not public.
  `stormdesk-login` runs the program `/usr/libexec/pam-session SERVICE USER TTY PROGRAM`, which the system
  provides (`pam-session`). It opens the PAM session, starts PROGRAM as root, waits for it, closes the session
  and ends as PROGRAM did; 77 means that PAM refused and PROGRAM did not run. PROGRAM is `stormdesk-login`
  again, which starts the user's session as ADR-0013 says. Limits that a module sets are those of this process
  and what it starts, never the daemon's.
- Who is logged in is in `/etc/stormdesk/login.conf`, with the keys `AutomaticLoginEnable` and `AutomaticLogin`
  in `[daemon]`, which administrators know. Only root can change it: the Settings app runs `sudo`, and has no
  rights of its own.
- Logins with a password stay as they are (ADR-0013).

## Consequences
- Whoever starts the machine has that user's desktop. It is off unless somebody turns it on.
- The library has had no audit of its own. It decides nothing about a password here.
- An account whose password is locked is still logged in; one that has expired is not.
- The greeter's package needs a system that provides `pam-session`. A system with another PAM can provide it too.
