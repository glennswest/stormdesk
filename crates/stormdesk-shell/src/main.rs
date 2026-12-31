//! stormdesk shell binary.
//!
//! On a compositor with wlr-layer-shell the panel is a layer surface on the bottom edge
//! (PANEL-001), or the edge the settings give. Elsewhere, or with `--window`, it is a regular
//! window. It follows `stormdesk-settingsd` (#56) and, when the stormdesk compositor runs it,
//! connects to the compositor's private socket (ADR-0006): the window list shows the
//! compositor's windows and acts on them through it.

use anyhow::Context as _;
use stormdesk_proto::ipc::CompositorToShell;
use stormdesk_shell::layer::{self, LayerError};
use stormdesk_shell::panel::{self, PanelOptions, Wiring};
use stormdesk_shell::{about, apps, icons, ipc, settings};
use tracing::{debug, info, warn};

/// The panel window's xdg-shell app id.
const APP_ID: &str = "stormdesk-shell";

const USAGE: &str = "stormdesk-shell [--demo] [--dark] [--window | --about]\n\
  --about shows the About window instead of the panel\n\
  --dark  start dark; settingsd's appearance.color-scheme replaces it once it answers";

/// The compositor link's two ends for the panels: its requests, and its messages forwarded by
/// a thread of its own to `forward`.
fn link_to_compositor(
    forward: impl Fn(CompositorToShell) -> bool + Send + 'static,
) -> Option<ipc::Requests> {
    let path = ipc::socket_path()?;
    let launched_by_compositor = std::env::var_os(stormdesk_proto::COMPOSITOR_SOCKET_ENV).is_some();
    if !launched_by_compositor && !path.exists() {
        return None;
    }
    let mut link = match ipc::connect(&path) {
        Ok(link) => link,
        Err(e) => {
            warn!(%e, "no link to the compositor");
            return None;
        }
    };
    info!(path = %path.display(), "linked to the compositor");
    let requests = match link.requests() {
        Ok(r) => r,
        Err(e) => {
            warn!(%e, "no way to send to the compositor");
            return None;
        }
    };
    let spawned = std::thread::Builder::new()
        .name("compositor-link".into())
        .spawn(move || {
            loop {
                match link.recv() {
                    Ok(msg) => {
                        debug!(?msg, "from the compositor");
                        if !forward(msg) {
                            return;
                        }
                    }
                    Err(e) => {
                        info!(%e, "the compositor link closed");
                        return;
                    }
                }
            }
        });
    if let Err(e) = spawned {
        warn!(%e, "no thread for the compositor link");
        return None;
    }
    Some(requests)
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let mut opts = PanelOptions::default();
    let mut window = false;
    let mut show_about = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--demo" => opts.demo = true,
            "--dark" => opts.settings.dark = true,
            "--window" => window = true,
            "--about" => show_about = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if show_about {
        let _quit = stormdesk_platform::install_from_env(APP_ID)
            .context("stormdesk-shell needs a Wayland session")?;
        let (tx, rx) = std::sync::mpsc::channel();
        settings::spawn_follower(opts.settings.clone(), move |s| tx.send(s).is_ok())?;
        about::run(opts.settings.dark, rx)?;
        return Ok(());
    }
    let wiring = |requests| {
        let (tx, app_changes) = std::sync::mpsc::channel();
        let apps = apps::follow(apps::dirs(), move |i| tx.send(i).is_ok()).unwrap_or_else(|e| {
            warn!(%e, "desktop entries are not watched");
            apps::load(&apps::dirs())
        });
        Wiring {
            requests,
            apps,
            app_changes: Some(app_changes),
            icon_dirs: icons::dirs(),
            file: panel::window_list_file(),
            menu_file: panel::menu_file(),
            ends_machine: panel::ends_machine(),
        }
    };

    if !window && let Ok(conn) = wayland_client::Connection::connect_to_env() {
        let (tx, rx) = layer::settings_channel();
        settings::spawn_follower(opts.settings.clone(), move |s| tx.send(s).is_ok())?;
        let (to_panels, from_compositor) = layer::compositor_channel();
        let requests = link_to_compositor(move |m| to_panels.send(m).is_ok());
        match layer::run_wired(
            conn,
            opts.clone(),
            wiring(requests),
            Some(rx),
            Some(from_compositor),
            None,
        ) {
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
    settings::spawn_follower(opts.settings.clone(), move |s| tx.send(s).is_ok())?;
    let (to_panel, from_compositor) = std::sync::mpsc::channel();
    let requests = link_to_compositor(move |m| to_panel.send(m).is_ok());
    let shared = panel::Shared::new(opts.clone(), wiring(requests));
    let mut panel = panel::build(opts, shared, 1)?;
    panel.follow_settings(rx);
    panel.follow_compositor(from_compositor);
    panel.run()?;
    Ok(())
}
