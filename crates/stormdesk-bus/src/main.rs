//! `stormdesk-bus`: the message bus of a session that has none (SESS-008, ADR-0018).
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::pin::pin;

use anyhow::{Context as _, Result, bail};
use busd::bus::{Bus, address_of};
use futures_util::future::{Either, select};
use tracing::{info, warn};
use zruntime::LocalRuntime;
use zruntime::signal::{Signal, Signals};

const USAGE: &str = "stormdesk-bus --socket PATH";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut socket = None;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--socket") => socket = Some(PathBuf::from(args.next().context(USAGE)?)),
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => bail!("unknown argument {}\n{USAGE}", a.to_string_lossy()),
        }
    }
    let socket = socket.context(USAGE)?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let runtime = LocalRuntime::new().context("the runtime")?;
    runtime.block_on(serve(&runtime, &socket))
}

/// Serve the bus on `socket` until this process is asked to end.
async fn serve(runtime: &LocalRuntime, socket: &Path) -> Result<()> {
    // Before anybody can know of the bus, so that it cleans up however soon it is asked to end.
    let mut signals =
        Signals::new(runtime, [Signal::Interrupt, Signal::Terminate]).context("signals")?;
    // Without a configuration it lets in the user it runs as, and nobody else.
    let mut bus = Bus::for_address(Some(&address_of(socket)))
        .await
        .with_context(|| format!("listening on {}", socket.display()))?;
    info!(socket = %socket.display(), "listening");
    let ended = match select(pin!(signals.recv()), pin!(bus.run())).await {
        Either::Left((signal, _)) => signal.map(|_| ()).context("signals"),
        Either::Right((ran, _)) => ran.context("the bus"),
    };
    if let Err(e) = bus.cleanup().await {
        warn!(%e, "removing the socket");
    }
    ended
}
