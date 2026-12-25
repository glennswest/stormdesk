//! A panic is caught where it should be: in a call, a thread and a task (#104).
//!
//! `scripts/release.sh` runs it built as what ships, with the same profile and C library: with
//! stormrt v0.3.2 and link-time optimisation each of these ended the program.
#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let call = std::panic::catch_unwind(|| panic!("in a call, on purpose")).is_err();
    let thread = std::thread::spawn(|| panic!("in a thread, on purpose"));
    let thread = thread.join().is_err();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("no runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let task = runtime.block_on(async {
        let task = tokio::spawn(async { panic!("in a task, on purpose") });
        task.await.is_err()
    });
    println!("panics caught: call {call}, thread {thread}, task {task}");
    if call && thread && task {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
