# ADR-0019: The automatic login goes through PAM, in a process of its own

Status: Accepted

## Context
The owner wants a machine that starts to a user's desktop without a password being asked for or stored (#132).
ADR-0013 left PAM out, because it loads C modules into the process that holds root. StormCOS Lite now has a PAM
library in Rust with its modules built in, which loads nothing and reads the usual stacks in `/etc/pam.d`.

## Decision
- The automatic login uses the PAM service `stormdesk-autologin`, whose file is in the greeter's package. The
  administrator's rules for accounts and sessions (expiry, `nologin`, limits) count there. Its `auth` part asks
  nothing and refuses root; `stormdesk-login` refuses root itself as well.
- PAM does not run in the daemon. `stormdesk-login` starts itself again as root for that session; this process
  opens the PAM session, starts the user's session as ADR-0013 says, waits for it and closes the PAM session.
  Limits that a module sets are those of this process and what it starts, never the daemon's.
- The library is a dependency pinned to a commit, used through a safe interface: `stormdesk-login` keeps
  `#![forbid(unsafe_code)]`. It is the one git source that `deny.toml` allows.
- Who is logged in is in `/etc/stormdesk/login.conf`, with the keys `AutomaticLoginEnable` and `AutomaticLogin`
  in `[daemon]`, which administrators know. Only root can change it: the Settings app runs `sudo`, and has no
  rights of its own.
- Logins with a password stay as they are (ADR-0013).

## Consequences
- Whoever starts the machine has that user's desktop. It is off unless somebody turns it on.
- The library has had no audit of its own. It decides nothing about a password here.
- The package needs the PAM stacks that the service includes, which Lite's `lite-pam` has.
