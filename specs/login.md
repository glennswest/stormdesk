# Login — Spec

Prefix: LOGIN · Phase: M1

## Purpose
From a started machine to a user's desktop, and back: the greeter (`stormdesk-greeter`) asks who is
there, and `stormdesk-login` checks the answer and starts the session (#81, ADR-0013).

## Standards
- The account files `/etc/passwd`, `/etc/shadow`, `/etc/group`, and the hash formats `$y$` (yescrypt),
  `$6$` (SHA-512) and `$5$` (SHA-256).
- The freedesktop.org Base Directory Specification, for `XDG_RUNTIME_DIR`.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| LOGIN-001 | MUST | M1 | The greeter fills the screen and shows the machine's name, the time, the accounts that can log in, and a field for the name of one that is not listed. With one account it is chosen already. |
| LOGIN-002 | MUST | M1 | Listed are accounts with a user ID from 1000 to 59999 and a shell that is not `nologin` or `false`, by full name where there is one. root is not listed. |
| LOGIN-003 | MUST | M1 | A password is right when it matches the account's hash in `/etc/shadow`. An account that is locked, expired, has no password or has a hash of another format cannot log in. |
| LOGIN-004 | MUST | M1 | A refusal says the same thing whatever the reason, and an unknown name takes as long as a wrong password. |
| LOGIN-005 | MUST | M1 | After 5 wrong passwords in a row for a name, that name is refused for 30 s, twice as long after each further one, up to 15 min. The greeter shows the time left. A right password starts the count again. |
| LOGIN-006 | MUST | M1 | The greeter runs as a user of its own without rights. Only `stormdesk-login` reads `/etc/shadow`, and it answers only the greeter it started. |
| LOGIN-007 | MUST | M1 | The session runs as the user, with the user's groups and those that own the display and input devices (`video`, `input`), in the home directory (`/` when it is missing), with only `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `LANG`, the `XDG_*` session variables and the seat's in its environment. |
| LOGIN-008 | MUST | M1 | `XDG_RUNTIME_DIR` is `/run/user/<uid>`, the user's own and closed to others (0700). One that the user has already is used as it is. One made for the session is removed when the session ends, unless other programs of the user still run. |
| LOGIN-009 | MUST | M1 | When the session ends, whatever the reason, the greeter is back. A greeter or session that ends at once is started again with a growing delay, up to 10 s. |
| LOGIN-010 | MUST | M1 | The greeter has buttons to restart and to shut down, each asked about once more. |
| LOGIN-011 | MUST | M1 | The greeter shows the keyboard layout in use, and lets another be chosen for the password. |
| LOGIN-012 | MUST | M1 | A user who is logged in on one tab (BOOT-001) is not logged in on another: after the right password, the greeter says which tab the session is on. |

## Acceptance tests
**LOGIN-002-a** — Given root, a daemon with `/sbin/nologin` and two users, then the two users are listed.
**LOGIN-003-a** — Given a `$y$`, a `$6$` and a `$5$` hash made by the system's `crypt`, then the right
password is accepted for each and any other refused.
**LOGIN-003-b** — Given a hash with `!` before it, an empty one, or an account past its expiry day,
then the password it was made with is refused.
**LOGIN-005-a** — Given 5 wrong passwords, when the right one comes within 30 s, then it is refused,
and after 30 s it is accepted.
**LOGIN-009-a** — Given a machine that starts `stormdesk-login`, with one account, then the greeter shows; a
wrong password is refused; the right one leads to the desktop, where the terminal in the menu runs a command
as that user and Settings switches light and dark; logging out leads back to the greeter, the runtime directory is gone, and the user can log in
again. (`cargo xtask drm-test`)
**LOGIN-012-a** — Given a user who is logged in, when the right password is given on another tab, then it is
refused with the tab of the session; when that has ended, then it is accepted.
**LOGIN-008-a** — Given a user with another session and a runtime directory, when the user logs in and out
here, then what was in the directory is there all the time.
**LOGIN-008-b** — Given a user without one, then it is made at the login and gone after the logout; it stays
where a program of the user still runs, or where another directory has taken its place.
