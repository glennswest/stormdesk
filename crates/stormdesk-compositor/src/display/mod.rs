//! Drawing and showing an output's scene on a display device (ADR-0012).
//!
//! - [`compose`]: the scene drawn with the CPU.
//! - `software`: that, shown from buffers any display device has.
//! - `gles`: the scene drawn by a GPU through GBM, EGL and OpenGL ES (the `c-render` feature).
//!
//! The two have the same face: a `Painter` for each device and a `Screen` for each monitor.
#![forbid(unsafe_code)]

pub mod compose;
#[cfg(feature = "c-render")]
mod gles;
#[cfg(not(feature = "c-render"))]
mod software;

#[cfg(feature = "c-render")]
pub(crate) use gles::{Painter, Screen};
#[cfg(not(feature = "c-render"))]
pub(crate) use software::{Painter, Screen};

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
