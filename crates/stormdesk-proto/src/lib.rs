//! Private wire protocol between stormdesk components (ADR-0006).
//!
//! Standard Wayland and D-Bus interfaces come first; this crate covers only what they do not.

pub mod ipc;
pub mod settings;

/// Bumped on any breaking change to [`ipc`] types.
pub const PROTO_VERSION: u32 = 1;

/// Socket path relative to `$XDG_RUNTIME_DIR`.
pub const COMPOSITOR_SOCKET: &str = "stormdesk/compositor.sock";
