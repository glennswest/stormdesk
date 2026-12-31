//! `stormdesk-terminal`: a shell in a window (specs/terminal.md).
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Context as _, bail};
use stormdesk_terminal::pty::{self, Program};
use stormdesk_terminal::view::View;

/// The window's xdg-shell app id.
const APP_ID: &str = "stormdesk-terminal";

const USAGE: &str = "stormdesk-terminal [-e COMMAND [ARGUMENTS…]]\n  \
                     -e  run COMMAND in place of the user's shell; it takes the rest of the line";

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut program = None;
    match args.next() {
        None => {}
        Some(a) if a == pty::CHILD => bail!("starting the program: {}", pty::become_program(args)),
        Some(a) if a == "-e" => {
            let command: Vec<OsString> = args.collect();
            if command.is_empty() {
                bail!("-e needs a command\n{USAGE}");
            }
            program = Some(Program {
                command,
                login: false,
            });
        }
        Some(a) if a == "--help" || a == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        Some(a) => bail!("unknown argument {}\n{USAGE}", a.to_string_lossy()),
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let program = program.unwrap_or_else(|| {
        Program::shell(
            std::env::var_os("SHELL"),
            &std::fs::read_to_string("/etc/passwd").unwrap_or_default(),
            rustix::process::getuid().as_raw(),
        )
    });
    let _quit = stormdesk_platform::install_from_env(APP_ID)
        .context("stormdesk-terminal needs a Wayland session")?;
    let this = std::env::current_exe().context("finding this program")?;
    let view = View::new(this, &program, std::env::var_os("HOME").map(PathBuf::from))?;
    view.follow_settings().context("following the settings")?;
    view.run()?;
    Ok(())
}
