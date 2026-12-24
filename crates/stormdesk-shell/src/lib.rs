//! stormdesk shell. Thin Slint view over `stormdesk-model` (ADR-0002).
//!
//! - [`panel`]: the panel component wired to the model.
//! - [`layer`]: the panel as a wlr-layer-shell surface (PANEL-001), on a Slint platform of ours.
//! - [`settings`]: the settings the shell applies, followed from settingsd (#56).
//! - [`ipc`]: the shell's end of the compositor's private socket (ADR-0006).
//! - [`apps`]: the desktop entries app-ids resolve to (WLIST-010).
//! - [`icons`]: the apps' pictures (THEME-005).
//! - [`menu`]: the application menu (MENU).

pub mod about;
pub mod apps;
pub mod icons;
pub mod ipc;
pub mod layer;
pub mod menu;
pub mod panel;
pub mod settings;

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
