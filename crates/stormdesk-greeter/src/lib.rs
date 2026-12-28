//! stormdesk's greeter (specs/login.md): it asks who is there. It decides nothing itself:
//! `stormdesk-login` checks the password over [`link::Login`]. Where the display has tabs, the boot
//! screen and the log are this program too ([`boot`]).
#![deny(unsafe_code)]

pub mod boot;
pub mod lines;
pub mod link;
pub mod view;

/// The operating system the boot screen names, for `stormdesk-early` to read in time.
pub use stormdesk_platform::os::Os;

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
