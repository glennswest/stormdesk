//! Date & Time for the settings apps: the system's time [`service`], and the [`page`] that plugs into
//! `stormsettings` (SET-017, ADR-0021). stormdesk's own Settings uses the service for its page (SET-015).
#![forbid(unsafe_code)]

pub mod page;
pub mod service;
