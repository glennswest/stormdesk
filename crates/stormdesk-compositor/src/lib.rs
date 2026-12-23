//! stormdesk compositor (ADR-0003, specs/compositor.md).
//!
//! - [`state`]: the Wayland globals and window policy hooks, independent of any backend.
//! - [`headless`]: the headless backend and test harness (COMP-001).
//! - [`nested`]: a window per output on another Wayland session (ADR-0010).
//! - [`drm`]: real displays and input devices (COMP-001, COMP-021, ADR-0011).
//! - [`scene`], [`render`]: what an output shows, and drawing it with a GPU.
//! - [`edid`]: who made a monitor.
//! - [`ipc`]: the private shell↔compositor socket (ADR-0006).
//! - [`arrangement`]: where each monitor goes in the desktop (COMP-002, COMP-015).
//! - [`output_management`]: the monitors as clients see and arrange them (SET-006).
//! - [`policy`], [`supervisor`]: placement, snapping and shell supervision logic.
//! - [`decoration`]: the title bars of windows the compositor decorates (COMP-003).
//! - [`slint_surface`]: the fallback path that draws shell surfaces inside the compositor (#4).
//! - [`backend`]: FFI edges, the only place `unsafe` is allowed.

pub mod arrangement;
pub mod backend;
pub mod decoration;
pub mod drm;
pub mod edid;
mod guard;
pub mod headless;
pub mod ipc;
pub mod nested;
pub mod output_management;
pub mod policy;
mod render;
pub mod scene;
pub mod slint_surface;
pub mod state;
pub mod supervisor;
