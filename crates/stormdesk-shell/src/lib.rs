//! stormdesk shell. Thin Slint view over `stormdesk-model` (ADR-0002).
//!
//! - [`panel`]: the panel component wired to the model.
//! - [`layer`]: the panel as a wlr-layer-shell surface (PANEL-001), on a Slint platform of ours.

pub mod layer;
pub mod panel;

mod ui {
    // Generated from ui/shell.slint by build.rs.
    #![allow(
        clippy::all,
        clippy::unwrap_used,
        clippy::expect_used,
        missing_debug_implementations
    )]
    slint::include_modules!();
}
