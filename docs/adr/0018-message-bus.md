# ADR-0018: The session's message bus is busd, in a program of ours

Status: Accepted

## Context
Settings and notifications go over D-Bus (ADR-0006). The session started `dbus-daemon` where the user had no
bus. That is C, and with it come `libdbus-1`, `libexpat`, `libsystemd`, `libselinux`, `libaudit` and
`libcap-ng`; StormCOS Lite's images have none of them (owner, 2026-12-24: "No C or C related in base image").
So on those images no setting could be changed (#106).

Two ways were open: a small bus of our own, or an existing one in Rust. busd 0.9.0 (2026-12-19) is one: MIT,
no C of its own, maintained by the authors of zbus, with tests for its protocol, limits per user and
policies. It calls itself alpha. It does not start services by name yet.

## Decision
- **`stormdesk-bus` is a program of ours around busd's library.** So it is built, linked with stormrt, checked
  for licences and packaged like the rest, and it has only the options we need.
- **The version is exact (`=0.9.0`).** The library is internal to busd and may change in any release. A new
  version is a change like any other; the tests of SESS-008 and `drm-test` decide.
- **Only where the session is given no bus.** A system with a bus for each user keeps it.
- **It lets in the user it runs as,** which is what busd does without a configuration. It reads none.

## Consequences
- Settings and notifications work on an image without C.
- Programs that expect the bus to start a service get an error. Ours are started by the session. An
  application that needs a portal or the accessibility bus finds none unless something starts it.
- zbus is in the tree twice: 6 for busd, 5 for our programs, until they move to 6.
- When the bus ends, so does what goes over it, until the next login. The session does not start it again,
  since programs do not connect again.
