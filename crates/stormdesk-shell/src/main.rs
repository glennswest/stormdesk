//! stormdesk shell binary.
//!
//! On a compositor with wlr-layer-shell the panel is a layer surface on the bottom edge
//! (PANEL-001). Elsewhere, or with `--window`, it is a regular window.

use stormdesk_shell::layer::{self, LayerError};
use stormdesk_shell::panel::{self, PanelOptions};
use tracing::info;

const USAGE: &str = "stormdesk-shell [--demo] [--dark] [--window]";

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut opts = PanelOptions::default();
    let mut window = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--demo" => opts.demo = true,
            "--dark" => opts.dark = true,
            "--window" => window = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}\n{USAGE}"),
        }
    }

    if !window && let Ok(conn) = wayland_client::Connection::connect_to_env() {
        match layer::run(conn, opts, None) {
            Err(LayerError::NoLayerShell) => {
                info!("the compositor has no layer-shell; the panel runs as a window");
            }
            other => return Ok(other?),
        }
    }
    panel::build(opts)?.run()?;
    Ok(())
}
