//! Private wire protocol between stormdesk components (ADR-0006).
//!
//! Standard Wayland and D-Bus interfaces come first; this crate covers only what they do not.

pub mod displays;
pub mod ipc;
pub mod login;
pub mod menu;
pub mod settings;
pub mod window_list;

/// Bumped on any breaking change to [`ipc`] types. 2: the window list's feed and requests
/// (WLIST, #21). 3: launch tokens, logging out and the greeter's messages (#81).
/// 4: the colour scheme (COMP-024). 5: reduced motion (COMP-013).
/// 6: the boot screen, the log and switching terminals (BOOT). 7: what follows a logout (SESS-005).
/// 8: the pointer's size (THEME-011). 9: how mice and touchpads behave (COMP-026), and how
/// large text is (THEME-012). 10: finding the pointer (COMP-028), high
/// contrast (THEME-007), and the font (THEME-013).
pub const PROTO_VERSION: u32 = 10;

/// The layer-shell namespace of the shell's panel surfaces; the compositor gives the panel the
/// keyboard by it (PANEL-009).
pub const PANEL_NAMESPACE: &str = "stormdesk-panel";

/// Socket path relative to `$XDG_RUNTIME_DIR`.
pub const COMPOSITOR_SOCKET: &str = "stormdesk/compositor.sock";

/// The compositor sets this to its socket's full path in the environment of the shell it launches,
/// so the shell finds the socket of the compositor that started it.
pub const COMPOSITOR_SOCKET_ENV: &str = "STORMDESK_COMPOSITOR_SOCKET";

/// `stormdesk-login` sets this to 1 in a session's environment: it restarts or shuts down the machine
/// when the session ends with the code for that ([`ipc::After`], SESS-005).
pub const ENDS_MACHINE_ENV: &str = "STORMDESK_ENDS_MACHINE";

/// The default socket path for a runtime directory: `<runtime_dir>/stormdesk/compositor.sock`.
pub fn compositor_socket(runtime_dir: &std::path::Path) -> std::path::PathBuf {
    runtime_dir.join(COMPOSITOR_SOCKET)
}
