//! stormdesk compositor binary (ADR-0003, specs/compositor.md).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use stormdesk_compositor::arrangement::Monitor;
use stormdesk_compositor::drm::Drm;
use stormdesk_compositor::headless::{ARRANGEMENTS_POLL, DEFAULT_SIZE, Headless};
use stormdesk_compositor::nested::Nested;
use stormdesk_proto::displays;
use stormdesk_proto::ipc::After;
use tracing::info;

const USAGE: &str = "stormdesk-compositor --backend drm|headless|nested [--socket NAME] \
     [--size WxH[@SCALE][,WxH[@SCALE]...]] [--shell PROGRAM] [--input-method PROGRAM]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// The monitors and input devices of this virtual terminal's seat (COMP-001, ADR-0011).
    Drm,
    /// No output hardware; clients connect over a Wayland socket (COMP-001).
    Headless,
    /// Each output a window on the Wayland session in `WAYLAND_DISPLAY` (COMP-001, ADR-0010).
    Nested,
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
    let mut outputs = None;
    let mut shell = None;
    let mut input_method = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--backend" => {
                backend = match args.next().as_deref() {
                    Some("drm") => Some(Backend::Drm),
                    Some("headless") => Some(Backend::Headless),
                    Some("nested") => Some(Backend::Nested),
                    other => bail!("unknown backend {other:?}\n{USAGE}"),
                }
            }
            "--socket" => socket = Some(args.next().context("--socket needs a name")?),
            "--size" => {
                outputs = Some(parse_outputs(&args.next().context("--size needs WxH")?)?);
            }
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
    let outputs = match (backend, outputs) {
        (Backend::Drm, Some(_)) => bail!("--size is for virtual outputs; monitors have their own"),
        (Backend::Drm, None) => Vec::new(),
        (_, outputs) => outputs.unwrap_or_else(|| vec![(DEFAULT_SIZE, 1.0)]),
    };
    Ok(Some(Args {
        backend,
        socket,
        outputs,
        shell,
        input_method,
    }))
}

/// The user's saved display arrangements: `$XDG_CONFIG_HOME/stormdesk/displays.toml`.
fn user_arrangements_path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(displays::user_file(&config))
}

fn main() -> Result<ExitCode> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let Some(args) = parse_args(std::env::args().skip(1))? else {
        return Ok(ExitCode::SUCCESS);
    };
    info!(
        ?args,
        proto = stormdesk_proto::PROTO_VERSION,
        "starting stormdesk-compositor"
    );
    // SESS-005: by its exit code the session knows what the machine does next.
    let after = match args.backend {
        Backend::Drm => {
            let mut drm = Drm::new(Headless::without_outputs()?)?;
            serve(drm.compositor_mut(), &args)?;
            drm.run()?;
            drm.compositor().state().after()
        }
        Backend::Headless => {
            let mut comp = virtual_outputs(&args)?;
            serve(&mut comp, &args)?;
            comp.run()?;
            comp.state().after()
        }
        Backend::Nested => {
            // The host is the session this was started in: connect before this compositor's own
            // socket exists.
            let host = wayland_client::Connection::connect_to_env()
                .context("the nested backend runs inside a Wayland session (WAYLAND_DISPLAY)")?;
            let mut comp = virtual_outputs(&args)?;
            serve(&mut comp, &args)?;
            Nested::new(comp, host)?.run()?;
            After::LogIn
        }
    };
    Ok(after.exit_code().into())
}

/// A compositor with the virtual outputs `--size` asks for.
fn virtual_outputs(args: &Args) -> Result<Headless> {
    let first = args.outputs.first().map_or(DEFAULT_SIZE, |o| o.0);
    let mut comp = Headless::new(first)?;
    for (i, &(size, _)) in args.outputs.iter().enumerate().skip(1) {
        comp.state_mut().add_output(Monitor {
            connector: format!("headless-{}", i + 1),
            make: "stormdesk".into(),
            model: "headless".into(),
            serial: String::new(),
            modes: vec![size.into()],
            scale: 1.0,
        });
    }
    Ok(comp)
}

/// Use the saved display arrangements, open the sockets and launch the shell and input method.
fn serve(comp: &mut Headless, args: &Args) -> Result<()> {
    // The saved arrangements, read again when they change (COMP-015, SET-006).
    comp.watch_arrangements(
        user_arrangements_path(),
        PathBuf::from(displays::ADMIN_FILE),
        ARRANGEMENTS_POLL,
    )?;
    // Scales given on the command line hold until the monitors change.
    for (i, &(_, scale)) in args.outputs.iter().enumerate() {
        if scale != 1.0 {
            comp.state_mut()
                .set_output_scale_of(&format!("headless-{}", i + 1), scale);
        }
    }
    let name = comp.listen(args.socket.as_deref())?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use stormdesk_compositor::headless::load_arrangements;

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
        assert_eq!(load_arrangements(&good).arrangement.len(), 1);
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "nonsense").unwrap();
        assert!(load_arrangements(&bad).arrangement.is_empty());
        assert!(
            load_arrangements(&dir.join("missing.toml"))
                .arrangement
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backend_is_required_and_only_built_ones_exist() {
        assert!(args("").is_err());
        assert_eq!(
            args("--backend nested").unwrap().unwrap().backend,
            Backend::Nested
        );
        let drm = args("--backend drm").unwrap().unwrap();
        assert_eq!(drm.backend, Backend::Drm);
        assert!(drm.outputs.is_empty(), "the monitors are the outputs");
        assert!(args("--backend drm --size 800x600").is_err());
        assert!(args("--backend winit").is_err());
        assert!(args("--size 0x10 --backend headless").is_err());
    }

    #[test]
    fn help_exits_cleanly() {
        assert!(args("--help").unwrap().is_none());
    }
}
