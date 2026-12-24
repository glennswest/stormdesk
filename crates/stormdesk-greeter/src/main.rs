//! `stormdesk-greeter`, which `stormdesk-login` runs on `stormdesk-compositor` (ADR-0013).
#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::{Context as _, Result};
use stormdesk_greeter::link::{Compositor, Login};
use stormdesk_greeter::view::View;
use stormdesk_proto::COMPOSITOR_SOCKET_ENV;
use stormdesk_proto::login::LOGIN_SOCKET_ENV;
use tracing::warn;
use wayland_client::Connection;

const APP_ID: &str = "stormdesk-greeter";

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let socket = std::env::var_os(LOGIN_SOCKET_ENV)
        .with_context(|| format!("{LOGIN_SOCKET_ENV} is not set: stormdesk-login starts this"))?;
    let (login, welcome) = Login::connect(Path::new(&socket))?;
    // Without the compositor's link the user clicks the window first.
    let link = std::env::var_os(COMPOSITOR_SOCKET_ENV).map(|p| Compositor::connect(Path::new(&p)));
    let (compositor, token) = match link {
        Some(Ok((c, token))) => (Some(c), Some(token)),
        Some(Err(e)) => {
            warn!("no link to the compositor: {e:#}");
            (None, None)
        }
        None => (None, None),
    };
    let conn = Connection::connect_to_env().context("the greeter needs a Wayland compositor")?;
    let _quit = stormdesk_platform::install_activated(conn, APP_ID, token)?;
    let layout = std::env::var("XKB_DEFAULT_LAYOUT").unwrap_or_default();
    View::new(login, &welcome, compositor, &layout)?.run()?;
    Ok(())
}
