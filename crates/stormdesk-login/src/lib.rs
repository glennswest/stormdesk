//! What `stormdesk-login` decides (specs/login.md): who can log in, whether a password is right,
//! and when a name has had too many wrong ones.
#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

pub mod accounts;
pub mod auth;
pub mod lockout;
pub mod run;
pub mod serve;
