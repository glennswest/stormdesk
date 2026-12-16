//! stormdesk compositor binary (ADR-0003, specs/compositor.md).

use anyhow::{Context, Result, bail};
use stormdesk_compositor::headless::{DEFAULT_SIZE, Headless};
use tracing::info;

const USAGE: &str = "stormdesk-compositor --backend headless [--socket NAME] [--size WxH]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// No output hardware; clients connect over a Wayland socket (COMP-001).
    Headless,
}

#[derive(Debug)]
struct Args {
    backend: Backend,
    socket: Option<String>,
    size: (i32, i32),
}

fn parse_size(s: &str) -> Result<(i32, i32)> {
    let (w, h) = s.split_once('x').context("size is WxH, e.g. 1920x1080")?;
    let (w, h): (i32, i32) = (w.parse()?, h.parse()?);
    if w <= 0 || h <= 0 {
        bail!("size must be positive");
    }
    Ok((w, h))
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Args>> {
    let mut backend = None;
    let mut socket = None;
    let mut size = DEFAULT_SIZE;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--backend" => {
                backend = match args.next().as_deref() {
                    Some("headless") => Some(Backend::Headless),
                    other => bail!("unknown backend {other:?}\n{USAGE}"),
                }
            }
            "--socket" => socket = Some(args.next().context("--socket needs a name")?),
            "--size" => size = parse_size(&args.next().context("--size needs WxH")?)?,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(None);
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    let backend = backend.with_context(|| format!("choose a backend\n{USAGE}"))?;
    Ok(Some(Args {
        backend,
        socket,
        size,
    }))
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let Some(args) = parse_args(std::env::args().skip(1))? else {
        return Ok(());
    };
    info!(
        ?args,
        proto = stormdesk_proto::PROTO_VERSION,
        "starting stormdesk-compositor"
    );
    match args.backend {
        Backend::Headless => {
            let mut comp = Headless::new(args.size)?;
            let name = comp.listen(args.socket.as_deref())?;
            // The one line on stdout: what a client sets WAYLAND_DISPLAY to.
            println!("WAYLAND_DISPLAY={}", name.to_string_lossy());
            comp.run()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Result<Option<Args>> {
        parse_args(s.split_whitespace().map(String::from))
    }

    #[test]
    fn headless_with_socket_and_size() {
        let a = args("--backend headless --socket wl-test --size 1280x720")
            .unwrap()
            .unwrap();
        assert_eq!(a.backend, Backend::Headless);
        assert_eq!(a.socket.as_deref(), Some("wl-test"));
        assert_eq!(a.size, (1280, 720));
    }

    #[test]
    fn backend_is_required_and_only_built_ones_exist() {
        assert!(args("").is_err());
        assert!(args("--backend nested").is_err());
        assert!(args("--size 0x10 --backend headless").is_err());
    }

    #[test]
    fn help_exits_cleanly() {
        assert!(args("--help").unwrap().is_none());
    }
}
