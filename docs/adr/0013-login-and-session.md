# ADR-0013: Login is a daemon of our own; the greeter is an unprivileged client of our compositor

Status: Accepted; "PAM is not used" is replaced by ADR-0020

## Context
#81 needs a way from a started machine to a user's desktop. The first image to carry stormdesk has
neither a service manager nor a message bus nor PAM, so nothing there checks a password, owns the
display or makes a user's runtime directory. (ADR-0012 is the hardware layer's, #83.)

## Decision
- `stormdesk-login` runs as root and is the only part that does. It has no UI and links no toolkit.
  It starts the greeter, answers it, and starts the session of who logged in, one after the other:
  the display belongs to one of them at a time.
- The greeter is a Slint program that `stormdesk-compositor` runs as its shell, so there is one
  display path, not two. Both run as the user `stormdesk-greeter`.
- They talk over a Unix socket in a directory only the greeter's user can enter, framed as the
  shell's messages are (ADR-0006). The daemon checks the peer's user ID as well.
- Passwords are checked against `/etc/shadow` with the `yescrypt` and `sha-crypt` crates (both MIT
  or Apache-2.0). PAM is not used: it loads C modules into the process that holds root. Machines
  whose accounts are not in the local files are not served until there is an ADR for them.
- Becoming the user is done without `unsafe`: the daemon starts itself again in a mode that sets
  the groups, the group and the user through nix, checks that root cannot be had back, and then
  executes the session.
- The session gets the groups `video` and `input` on top of the user's own, because the compositor
  opens the devices with its own rights (ADR-0012). A user who is not at the display has neither.
- The greeter's account need not exist: without one the greeter runs with an ID of a range nobody
  hands out.
- `stormdesk-session` supervises the user's part. It uses a message bus when there is one and goes
  without when there is none.

## Consequences
- Any program of the user at the display can read the keyboard while the session lasts, also when
  another terminal is shown. ADR-0012 accepts this for machines with one user, until there is a
  device broker.
- No fingerprint, smart card or network accounts yet.
- The hash crates have had no audit of their own. The tests check them against hashes made by the
  system's `crypt`.
- A password exists in the greeter's memory and the daemon's until it is checked; both overwrite
  their buffers, but the toolkit's text field keeps copies we cannot reach. The greeter's process
  therefore ends with each login.
