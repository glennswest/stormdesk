//! stormdesk's greeter (specs/login.md): it asks who is there. It decides nothing itself:
//! `stormdesk-login` checks the password over [`link::Login`].
#![deny(unsafe_code)]

pub mod link;
pub mod view;

mod ui {
    // Generated from ui/greeter.slint by build.rs.
    #![allow(
        clippy::all,
        clippy::unwrap_used,
        clippy::expect_used,
        missing_debug_implementations
    )]
    slint::include_modules!();
}
