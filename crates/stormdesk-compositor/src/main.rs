//! stormdesk compositor (ADR-0003, specs/compositor.md).
//!
//! Status: policy and supervision logic implemented and tested; the Smithay event loop and backends
//! are epic E1 work. Smithay is already a dependency with the backend features we need, so the
//! build environment (DRM, GBM, libinput, libseat, EGL) is validated from day one.

mod policy;
mod supervisor;

use anyhow::{Result, bail};
use tracing::info;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// Nested in an existing session (development).
    Winit,
    /// Bare metal via DRM/KMS + libinput + libseat.
    Drm,
    /// No output; for tests.
    Headless,
}

fn parse_backend() -> Result<Backend> {
    let mut args = std::env::args().skip(1);
    let mut backend = if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DISPLAY").is_some()
    {
        Backend::Winit
    } else {
        Backend::Drm
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--backend" => {
                backend = match args.next().as_deref() {
                    Some("winit") => Backend::Winit,
                    Some("drm") => Backend::Drm,
                    Some("headless") => Backend::Headless,
                    other => bail!("unknown backend {other:?}"),
                }
            }
            "--help" | "-h" => {
                println!("stormdesk-compositor [--backend winit|drm|headless]");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other}"),
        }
    }
    Ok(backend)
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let backend = parse_backend()?;
    info!(?backend, proto = stormdesk_proto::PROTO_VERSION, "starting stormdesk-compositor");

    // E1: build the calloop event loop, Smithay Display, globals for the protocols listed in
    // specs/compositor.md, the selected backend, and spawn the shell via `supervisor::Backoff`.
    bail!("compositor event loop not implemented yet (epic E1)")
}
