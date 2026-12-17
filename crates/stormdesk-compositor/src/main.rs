//! stormdesk compositor binary (ADR-0003, specs/compositor.md).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use stormdesk_compositor::arrangement::{Arrangement, ArrangementFile, Monitor};
use stormdesk_compositor::headless::{DEFAULT_SIZE, Headless};
use tracing::{info, warn};

const USAGE: &str = "stormdesk-compositor --backend headless [--socket NAME] \
     [--size WxH[@SCALE][,WxH[@SCALE]...]] [--shell PROGRAM] [--input-method PROGRAM]";

/// The administrator's default display arrangements (COMP-015).
const ADMIN_ARRANGEMENTS: &str = "/etc/stormdesk/displays.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// No output hardware; clients connect over a Wayland socket (COMP-001).
    Headless,
}

#[derive(Debug)]
struct Args {
    backend: Backend,
    socket: Option<String>,
    /// One headless output per entry: its mode in physical pixels and its scale.
    outputs: Vec<((i32, i32), f64)>,
    /// The shell to launch and supervise (COMP-009).
    shell: Option<String>,
    /// The input method to launch and supervise; the only client that may be one (#75).
    input_method: Option<String>,
}

/// `WxH[@SCALE]`, comma-separated: one output each (COMP-002).
fn parse_outputs(s: &str) -> Result<Vec<((i32, i32), f64)>> {
    s.split(',')
        .map(|one| {
            let (size, scale) = match one.split_once('@') {
                Some((size, scale)) => {
                    let scale: f64 = scale.parse().context("scale is a number, e.g. 1.5")?;
                    if !(scale.is_finite() && scale > 0.0) {
                        bail!("scale must be positive");
                    }
                    (size, scale)
                }
                None => (one, 1.0),
            };
            Ok((parse_size(size)?, scale))
        })
        .collect()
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
    let mut outputs = vec![(DEFAULT_SIZE, 1.0)];
    let mut shell = None;
    let mut input_method = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--backend" => {
                backend = match args.next().as_deref() {
                    Some("headless") => Some(Backend::Headless),
                    other => bail!("unknown backend {other:?}\n{USAGE}"),
                }
            }
            "--socket" => socket = Some(args.next().context("--socket needs a name")?),
            "--size" => outputs = parse_outputs(&args.next().context("--size needs WxH")?)?,
            "--shell" => shell = Some(args.next().context("--shell needs a program")?),
            "--input-method" => {
                input_method = Some(args.next().context("--input-method needs a program")?);
            }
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
        outputs,
        shell,
        input_method,
    }))
}

/// The arrangements in `path`; none when it does not exist. A file that cannot be read is
/// reported and left out: the desktop starts side by side rather than not at all.
fn load_arrangements(path: &Path) -> Vec<Arrangement> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            warn!(path = %path.display(), %e, "display arrangements not read");
            return Vec::new();
        }
    };
    match ArrangementFile::parse(&text) {
        Ok(f) => f.arrangement,
        Err(e) => {
            warn!(path = %path.display(), %e, "display arrangements not used");
            Vec::new()
        }
    }
}

/// The user's saved display arrangements: `$XDG_CONFIG_HOME/stormdesk/displays.toml`.
fn user_arrangements_path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("stormdesk").join("displays.toml"))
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
            let first = args.outputs.first().map_or(DEFAULT_SIZE, |o| o.0);
            let mut comp = Headless::new(first)?;
            let state = comp.state_mut();
            for (i, &(size, _)) in args.outputs.iter().enumerate().skip(1) {
                state.add_output(Monitor {
                    connector: format!("headless-{}", i + 1),
                    make: "stormdesk".into(),
                    model: "headless".into(),
                    serial: String::new(),
                    modes: vec![size],
                    scale: 1.0,
                });
            }
            let user = user_arrangements_path()
                .map(|p| load_arrangements(&p))
                .unwrap_or_default();
            state.set_arrangements(user, load_arrangements(Path::new(ADMIN_ARRANGEMENTS)));
            // Scales given on the command line hold until the monitors change.
            for (i, &(_, scale)) in args.outputs.iter().enumerate() {
                if scale != 1.0 {
                    state.set_output_scale_of(&format!("headless-{}", i + 1), scale);
                }
            }
            let name = comp.listen(args.socket.as_deref())?;
            let runtime =
                std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
            comp.serve_ipc(&stormdesk_proto::compositor_socket(Path::new(&runtime)))?;
            if let Some(shell) = &args.shell {
                comp.launch_shell(shell, std::iter::empty::<&str>(), Some(&name))?;
            }
            // The one input method clients' text fields talk to (COMP-017, #75).
            if let Some(program) = &args.input_method {
                comp.launch_input_method(program, std::iter::empty::<&str>(), Some(&name))?;
            }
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
        let a = args(
            "--backend headless --socket wl-test --size 1280x720 --shell stormdesk-shell \
             --input-method an-input-method",
        )
        .unwrap()
        .unwrap();
        assert_eq!(a.backend, Backend::Headless);
        assert_eq!(a.socket.as_deref(), Some("wl-test"));
        assert_eq!(a.outputs, [((1280, 720), 1.0)]);
        assert_eq!(a.shell.as_deref(), Some("stormdesk-shell"));
        assert_eq!(a.input_method.as_deref(), Some("an-input-method"));
        assert!(args("--backend headless --shell").is_err());
        assert!(args("--backend headless --input-method").is_err());
    }

    #[test]
    fn several_outputs_with_scales() {
        let a = args("--backend headless --size 1920x1080,7680x4320@2,2560x1440@1.25")
            .unwrap()
            .unwrap();
        assert_eq!(
            a.outputs,
            [
                ((1920, 1080), 1.0),
                ((7680, 4320), 2.0),
                ((2560, 1440), 1.25)
            ]
        );
        assert!(args("--backend headless --size 10x10@0").is_err());
        assert!(args("--backend headless --size 10x10@x").is_err());
        assert!(args("--backend headless --size 10x10,").is_err());
    }

    #[test]
    fn arrangement_files() {
        let dir = std::env::temp_dir().join(format!("stormdesk-arr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.toml");
        std::fs::write(
            &good,
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"headless-1\"\nx = 0\ny = 0\n",
        )
        .unwrap();
        assert_eq!(load_arrangements(&good).len(), 1);
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "nonsense").unwrap();
        assert!(load_arrangements(&bad).is_empty());
        assert!(load_arrangements(&dir.join("missing.toml")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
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
