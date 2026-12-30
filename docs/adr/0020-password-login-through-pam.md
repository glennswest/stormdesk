# ADR-0020: A login with a password goes through PAM where the system has it

Status: Accepted. Replaces "PAM is not used" in ADR-0013 and "Logins with a password stay as they are" in ADR-0019.

## Context
`stormdesk-login` checks passwords against `/etc/shadow` itself (ADR-0013). So what an administrator writes in
`/etc/pam.d` does not count at the display: `pam_nologin`, `pam_faildelay`, limits, a rule of their own, later a
fingerprint (#146, stormcos-lite#94). ADR-0019 already runs the system's `pam-session` for the automatic login. That
program now also checks a password, and opens a session for somebody who has been checked.

## Decision
- Where `/usr/libexec/pam-session` is, a password is checked by `pam-session --check stormdesk USER TTY`, with the
  password on its standard input: 0 is yes, 77 no, 78 that it is right and has to be changed first. Any other end,
  and a program that does not start, is no. There is no second try with our own check, which would undo the rules.
- The session then starts by `pam-session --authenticated stormdesk USER TTY`, as the automatic one does.
- Where the program is not there, passwords are checked as ADR-0013 says.
- `stormdesk-login` still decides who may be asked for: an account of LOGIN-002, never root. For any other name PAM is
  asked about a name that nobody has, and the answer is not used. So it takes as long as a wrong password, root's
  password cannot be tried here, and a password typed in the wrong field is not in PAM's log.
- The lockout (LOGIN-005) stays, before PAM is asked.
- The service's file, `/etc/pam.d/stormdesk`, is in the greeter's package.
- A password that has to be changed is changed on a console: the greeter says so.

## Consequences
- PAM still never runs in the daemon.
- The PAM library decides about passwords now. It has had no audit of its own (ADR-0019).
- An older `pam-session` takes `--check` for a service and answers 77 to everybody. The greeter's package conflicts with
  the version of StormCOS Lite's that is too old. Another system's has to know both calls.
- A right password that PAM refuses for another reason (expired, `nologin`) may be refused sooner than a wrong one, as
  only a wrong one is delayed.
