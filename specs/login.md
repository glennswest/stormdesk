# Login — Spec

Prefix: LOGIN · Phase: M1

## Purpose
From a started machine to a user's desktop, and back: the greeter (`stormdesk-greeter`) asks who is
there, and `stormdesk-login` checks the answer and starts the session (#81, ADR-0013, ADR-0020).

## Standards
- The account files `/etc/passwd`, `/etc/shadow`, `/etc/group`, and the hash formats `$y$` (yescrypt),
  `$6$` (SHA-512) and `$5$` (SHA-256).
- The freedesktop.org Base Directory Specification, for `XDG_RUNTIME_DIR`.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| LOGIN-001 | MUST | M1 | The greeter fills the screen and shows, in a card in the middle, who logs in (a picture with the first letter, the name), the password field and the Log in button. With one account it is chosen already and the password field has the keyboard; with several the card lists them first, for the pointer or the arrow keys and Enter; "Somebody else" asks for a name. Behind the card is the desktop's background (THEME-008), dark. A bar along the foot has the operating system's logo and name (THEME-010), the machine's name, About, the keyboard layout, the date and time (the hours counted as the machine's language has them, as the desktop's clock does by default, PANEL-003) and the power button. Nothing else shows, and no bar with the boot screen's tabs (BOOT-001). (#109) |
| LOGIN-002 | MUST | M1 | Listed are accounts with a user ID from 1000 to 59999 and a shell that is not `nologin` or `false`, by full name where there is one. root is not listed. |
| LOGIN-003 | MUST | M1 | Without PAM (LOGIN-016) a password is right when it matches the account's hash in `/etc/shadow`. An account that is locked, expired, has no password or has a hash of another format cannot log in. |
| LOGIN-004 | MUST | M1 | A refusal says the same thing whatever the reason, and an unknown name takes as long as a wrong password. |
| LOGIN-005 | MUST | M1 | After 5 wrong passwords in a row for a name, that name is refused for 30 s, twice as long after each further one, up to 15 min. The greeter shows the time left. A right password starts the count again. |
| LOGIN-006 | MUST | M1 | The greeter runs as a user of its own without rights. Here only `stormdesk-login`, and PAM's program for it (LOGIN-016), read `/etc/shadow`, and it answers only the greeter it started. |
| LOGIN-007 | MUST | M1 | The session runs as the user, with the user's groups and those that own the display and input devices (`video`, `input`), in the home directory (`/` when it is missing), with only `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `LANG`, the `XDG_*` session variables, the seat's, and the one that says that the machine can be ended from it (SESS-005) in its environment, and what a session of PAM adds to those (LOGIN-014, LOGIN-016). |
| LOGIN-008 | MUST | M1 | `XDG_RUNTIME_DIR` is `/run/user/<uid>`, the user's own and closed to others (0700). One that the user has already is used as it is. One made for the session is removed when the session ends, unless other programs of the user still run. |
| LOGIN-009 | MUST | M1 | When the session ends, whatever the reason, the greeter is back. A greeter or session that ends at once is started again with a growing delay, up to 10 s. |
| LOGIN-010 | MUST | M1 | The greeter has a power button. It asks once more, with Cancel, Restart and Shut down; Esc cancels, Enter shuts down. |
| LOGIN-011 | MUST | M1 | The greeter shows the keyboard layout in use by its plain name, and lets another be chosen from a list. |
| LOGIN-012 | MUST | M1 | A user who is logged in on one tab (BOOT-001) is not logged in on another: after the right password, the greeter says which keys lead to the session. |
| LOGIN-013 | MUST | M1 | With `AutomaticLoginEnable=true` and `AutomaticLogin=<name>` in the section `[daemon]` of `/etc/stormdesk/login.conf`, that user's session starts without the greeter, once for each start of `stormdesk-login`, on the first login's tab when its turn comes (BOOT-005). After a logout the greeter shows. No password is stored or asked for, so a changed one changes nothing. The file counts only if root owns it and nobody else can write it. Without the file nobody is logged in so; no package has it, so that no upgrade resets it. (#132) |
| LOGIN-014 | MUST | M1 | The automatic login goes through the PAM service `stormdesk-autologin`, by the system's `pam-session` (ADR-0019). root, an account that is not listed (LOGIN-002), and one that PAM refuses, also because it is expired or has to change its password, are not logged in: the greeter shows and the log says why. An account that is not there yet is looked for again for 30 s. (#132) |
| LOGIN-015 | MUST | M1 | `stormdesk-login --automatic <name>` and `--automatic off`, as root only, change the two keys and leave the rest of the file as it is. The file is replaced atomically. A name that LOGIN-014 would refuse is refused here. (#132) |
| LOGIN-016 | MUST | M1 | Where the system has `/usr/libexec/pam-session`, that asks PAM, by the service `stormdesk`, whether a password is right and the user may log in, and the session is one of PAM (ADR-0020). What it does not allow is refused, also when it cannot be started. root and names that LOGIN-002 does not list are refused whatever PAM says, and PAM is not told those names. For a password that has to be changed first the greeter says so, and that it is done on a console. LOGIN-004 and LOGIN-005 hold as without PAM. (#146) |

## Acceptance tests
**LOGIN-016-a** — Given a system with `pam-session`, when it says yes to a password, then its session starts within
one of PAM, though `/etc/shadow` has no such password; when it says no or does not start, then the login is refused,
though `/etc/shadow` has it. (also `cargo xtask drm-test`)
**LOGIN-016-b** — Given the same, when root, a user without a shell or a name that is not there is typed, then the
login is refused and PAM's log does not have the name.
**LOGIN-016-c** — Given a password that has to be changed, then the greeter says so and no session starts.
**LOGIN-013-a** — Given the automatic login of a user, when the machine starts, then the desktop shows and no
greeter before it; when the user has changed the password and the machine starts again, then the same; after a
logout the greeter shows. (`cargo xtask drm-test`)
**LOGIN-014-a** — Given `AutomaticLogin=root`, a name that is not there or a file that others can write, then
the greeter shows.
**LOGIN-015-a** — Given a file with comments and other keys, when the automatic login is set, changed and
switched off, then those are still there and the last choice is the one that counts.
**LOGIN-001-b** — Given one account, when the greeter shows, then the card is in the middle, nothing is along
the top, and a password typed with Enter is that account's.
**LOGIN-001-c** — Given two accounts, when Down and Enter are pressed and a password is typed, then it is the
second one's.
**LOGIN-001-d** — Given 15:20 and a machine in US English, then the greeter's clock reads 3:20 PM; in German,
15:20.
**LOGIN-010-a** — Given the greeter, when the power button is clicked, then it asks; Esc does nothing more,
Enter shuts the machine down.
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
refused with the keys that lead to the session; when that has ended, then it is accepted.
**LOGIN-008-a** — Given a user with another session and a runtime directory, when the user logs in and out
here, then what was in the directory is there all the time.
**LOGIN-008-b** — Given a user without one, then it is made at the login and gone after the logout; it stays
where a program of the user still runs, or where another directory has taken its place.
