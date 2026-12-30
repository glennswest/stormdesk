//! `stormdesk-open FILE|URL…`: open each with its default application (SESS-010).
#![forbid(unsafe_code)]

use std::process::ExitCode;

use stormdesk_open::{Places, open};

const USAGE: &str = "usage: stormdesk-open FILE|URL...

Opens each with its default application, as the mimeapps.list files and the
applications' own entries say.

Exit code: 0 opened, 1 used wrongly, 2 no such file, 3 no application for it,
4 the application did not start.";

fn main() -> ExitCode {
    let targets: Vec<_> = std::env::args_os().skip(1).collect();
    match targets.first().map(|t| t.to_string_lossy()).as_deref() {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        None => {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        }
        Some(_) => {}
    }
    let places = Places::from_env();
    let mut code = 0;
    for target in targets {
        if let Err(e) = open(&places, &target) {
            eprintln!("stormdesk-open: {e}");
            code = e.code();
        }
    }
    ExitCode::from(code)
}
