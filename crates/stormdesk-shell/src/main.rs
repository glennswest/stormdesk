//! stormdesk shell binary.
//!
//! On a compositor with wlr-layer-shell the panel is a layer surface on the bottom edge
//! (PANEL-001), or the edge the settings give. Elsewhere, or with `--window`, it is a regular
//! window. It follows `stormdesk-settingsd` (#56) and, when the stormdesk compositor runs it,
//! connects to the compositor's private socket (ADR-0006).

use anyhow::Context as _;
use stormdesk_shell::layer::{self, LayerError};
use stormdesk_shell::panel::{self, PanelOptions};
use stormdesk_shell::{ipc, settings};
use tracing::{debug, info, warn};

/// The panel window's xdg-shell app id.
const APP_ID: &str = "stormdesk-shell";

const USAGE: &str = "stormdesk-shell [--demo] [--dark] [--window]\n\
  --dark  start dark; settingsd's appearance.color-scheme replaces it once it answers";

/// Connect to the compositor's private socket, if there is one, and keep the link open on a
/// thread of its own.
fn link_to_compositor() {
    let Some(path) = ipc::socket_path() else {
        return;
    };
    let launched_by_compositor = std::env::var_os(stormdesk_proto::COMPOSITOR_SOCKET_ENV).is_some();
    if !launched_by_compositor && !path.exists() {
        return;
    }
    let mut link = match ipc::connect(&path) {
        Ok(link) => link,
        Err(e) => {
            warn!(%e, "no link to the compositor");
            return;
        }
    };
    info!(path = %path.display(), "linked to the compositor");
    let spawned = std::thread::Builder::new()
        .name("compositor-link".into())
        .spawn(move || {
            loop {
                match link.recv() {
                    Ok(msg) => debug!(?msg, "from the compositor"),
                    Err(e) => {
                        info!(%e, "the compositor link closed");
                        return;
                    }
                }
            }
        });
    if let Err(e) = spawned {
        warn!(%e, "no thread for the compositor link");
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut opts = PanelOptions::default();
    let mut window = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--demo" => opts.demo = true,
            "--dark" => opts.settings.dark = true,
            "--window" => window = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    link_to_compositor();

    if !window && let Ok(conn) = wayland_client::Connection::connect_to_env() {
        let (tx, rx) = layer::settings_channel();
        settings::spawn_follower(opts.settings, move |s| tx.send(s).is_ok())?;
        match layer::run(conn, opts, Some(rx), None) {
            Err(LayerError::NoLayerShell) => {
                info!("the compositor has no layer-shell; the panel runs as a window");
            }
            other => return Ok(other?),
        }
    }
    // A regular window, on stormdesk-platform: Wayland only, there is no X11 path (ADR-0009).
    let _quit = stormdesk_platform::install_from_env(APP_ID)
        .context("stormdesk-shell needs a Wayland session")?;
    let (tx, rx) = std::sync::mpsc::channel();
    settings::spawn_follower(opts.settings, move |s| tx.send(s).is_ok())?;
    let mut panel = panel::build(opts)?;
    panel.follow_settings(rx);
    panel.run()?;
    Ok(())
}
