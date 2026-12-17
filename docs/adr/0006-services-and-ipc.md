# ADR-0006: Daemons on D-Bus; shell↔compositor on a private versioned socket

Status: Accepted

## Decision
- System-facing services implement standard freedesktop D-Bus interfaces where they exist
  (org.freedesktop.Notifications, StatusNotifierWatcher, ScreenSaver, portal backends) using zbus.
- Desktop-private settings use `org.stormdesk.Settings1` served by `stormdesk-settingsd`, with a typed
  schema in `stormdesk-proto::settings`.
- Shell↔compositor features not covered by Wayland protocols use a Unix socket at
  `$XDG_RUNTIME_DIR/stormdesk/compositor.sock`, length-prefixed postcard frames, types in
  `stormdesk-proto::ipc`, with a `Hello { proto_version }` handshake. Peer credentials are checked;
  only processes the compositor launched may connect. After the handshake the compositor sends the
  window list's feed (every toplevel and the focused one) whenever it changes, and the shell sends the
  window list's requests (activate, minimize, close); `PROTO_VERSION` 2.

## Consequences
- Third-party tools work through standard interfaces; private IPC can change freely between releases.
