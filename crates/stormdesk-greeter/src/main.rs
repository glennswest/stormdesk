//! `stormdesk-greeter`, which `stormdesk-login` runs on `stormdesk-compositor` (ADR-0013).
#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::{Context as _, Result};
use stormdesk_greeter::boot::{show_boot, show_log};
use stormdesk_greeter::link::{Compositor, Login, Terminals};
use stormdesk_greeter::view::View;
use stormdesk_proto::COMPOSITOR_SOCKET_ENV;
use stormdesk_proto::login::{BOOT_TAB, LOG_TAB, LOGIN_SOCKET_ENV, TABS_ENV};
use tracing::warn;
use wayland_client::Connection;

const APP_ID: &str = "stormdesk-greeter";

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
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
    let terminals = Terminals::new(compositor);
    match tab() {
        Some(BOOT_TAB) => show_boot(login, terminals),
        Some(LOG_TAB) => show_log(login, terminals),
        _ => Ok(View::new(login, &welcome, terminals, &layout)?.run()?),
    }
}

/// The tab this is on, where the display has any (BOOT-001).
fn tab() -> Option<u8> {
    std::env::var(TABS_ENV).ok().filter(|v| v == "1")?;
    std::env::var("XDG_VTNR").ok()?.parse().ok()
}
