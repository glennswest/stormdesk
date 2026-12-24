//! Drawing and showing an output's scene on a display device (ADR-0012).
//!
//! - [`compose`]: the scene drawn with the CPU.
//! - `screen`: that, shown on a monitor from buffers any display device has.
#![forbid(unsafe_code)]

pub mod compose;
mod screen;

pub(crate) use screen::Screen;

/// Why a display device or a monitor is not used.
#[derive(Debug, thiserror::Error)]
#[error("{what}: {why}")]
pub(crate) struct CardError {
    pub what: &'static str,
    pub why: String,
    /// It may not be opened by us, or not yet.
    pub denied: bool,
}

/// Turn an error into a [`CardError`] saying what failed.
pub(crate) fn failed<E: std::fmt::Display>(what: &'static str) -> impl FnOnce(E) -> CardError {
    move |e| CardError {
        what,
        why: e.to_string(),
        denied: false,
    }
}
