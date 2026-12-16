# Notifications — Spec

Prefix: NOTIF · Phase: M2

## Standards
- Desktop Notifications Specification 1.2 (org.freedesktop.Notifications).

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| NOTIF-001 | MUST | M2 | `stormdesk-notifyd` implements Notify, CloseNotification, GetCapabilities (body, body-markup subset, actions, icon-static, persistence), GetServerInformation, signals. |
| NOTIF-002 | MUST | M2 | Popups stack at the output's top-right, max 3 visible, newest on top, 360 px wide. |
| NOTIF-003 | MUST | M2 | Default timeout 5 s (urgency low/normal); critical stays until dismissed; hover pauses the timer. |
| NOTIF-004 | MUST | M2 | Clicking the body invokes the "default" action; buttons for other actions. |
| NOTIF-005 | MUST | M2 | History list from the panel status icon, grouped by app, clear-all. Survives shell restart (stored by notifyd). |
| NOTIF-006 | MUST | M2 | Do-not-disturb toggle suppresses popups except critical. |
| NOTIF-007 | MUST | M2 | Body markup sanitized to b, i, u, a (href shown, not auto-opened), img disallowed. |
