//! What `stormdesk-login` decides (specs/login.md): who can log in, whether a password is right,
//! and when a name has had too many wrong ones.
#![forbid(unsafe_code)]

pub mod accounts;
pub mod auth;
pub mod automatic;
pub mod lockout;
pub mod log;
pub mod run;
pub mod serve;
pub mod stages;
