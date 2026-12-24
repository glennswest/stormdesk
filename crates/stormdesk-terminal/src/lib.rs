//! stormdesk's terminal (specs/terminal.md): a window onto a shell. The emulator is
//! [`stormdesk_model::terminal`]; [`pty`] runs the program; [`view`] draws the screen.
#![deny(unsafe_code)]

pub mod pty;
pub mod view;

mod ui {
    // Generated from ui/terminal.slint by build.rs.
    #![allow(
        clippy::all,
        clippy::unwrap_used,
        clippy::expect_used,
        missing_debug_implementations
    )]
    slint::include_modules!();
}
