# Session — Spec

Prefix: SESS · Phase: M1–M3

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| SESS-001 | MUST | M1 | A `stormdesk.desktop` Wayland session file starts `stormdesk-session`. |
| SESS-002 | MUST | M1 | Session starts, in order: settingsd, compositor (which starts the shell), notifyd, XDG autostart entries; uses systemd user units when available, direct supervision otherwise. |
| SESS-003 | MUST | M1 | Exports WAYLAND_DISPLAY, XDG_CURRENT_DESKTOP=stormdesk, XDG_SESSION_TYPE=wayland to the activation environment. |
| SESS-004 | MUST | M1 | Log out: ask clients to close (with a 10 s grace and a list of apps blocking), then stop services in reverse order. |
| SESS-005 | MUST | M3 | Shut down / restart / suspend via logind; inhibitors respected and shown. |
| SESS-006 | MUST | M3 | Screen lock via ext-session-lock; lock on suspend and after idle (setting). |
| SESS-007 | MUST | M3 | Portal backend for screenshot, screencast, settings, file chooser (delegated to a GTK/Qt backend initially). |
