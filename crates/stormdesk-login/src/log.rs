//! BOOT-006: the kernel's log and the journal's as one.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use stormdesk_proto::login::LogLine;
use tracing::{debug, warn};

const KEPT: usize = 5000;
/// Lines in one answer.
const AT_ONCE: usize = 500;
/// Characters of a line that are shown.
const LONGEST: usize = 1000;
/// Before the journal is asked again after it ended, or was not there yet.
const AGAIN: Duration = Duration::from_secs(5);

/// BOOT-007: text without anything that is not.
pub fn plain(text: &str) -> String {
    text.trim_end()
        .chars()
        .take(LONGEST)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[derive(Debug, Default)]
struct Lines {
    /// The number of the first line kept.
    first: u64,
    lines: VecDeque<LogLine>,
}

/// The last lines of the log.
#[derive(Debug, Default)]
pub struct Log(Mutex<Lines>);

impl Log {
    pub fn push(&self, line: LogLine) {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if log.lines.len() == KEPT {
            log.lines.pop_front();
            log.first += 1;
        }
        log.lines.push_back(line);
    }

    /// Lines from number `from` on, and the number to ask from next.
    pub fn since(&self, from: u64) -> (Vec<LogLine>, u64) {
        let log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let from = from.max(log.first);
        let skip = usize::try_from(from - log.first).unwrap_or(usize::MAX);
        let lines: Vec<LogLine> = log.lines.iter().skip(skip).take(AT_ONCE).cloned().collect();
        let next = from + lines.len() as u64;
        (lines, next)
    }
}

/// One record of `/dev/kmsg`: `<priority>,<number>,<microseconds>,…;<text>`, then lines with
/// more about it.
fn kernel(record: &str) -> Option<LogLine> {
    let (head, rest) = record.split_once(';')?;
    let mut fields = head.split(',');
    let priority: u32 = fields.next()?.parse().ok()?;
    let time: u64 = fields.nth(1)?.parse().ok()?;
    // Programs write there too, before there is a journal.
    let source = if priority >> 3 == 0 { "kernel" } else { "" };
    Some(LogLine {
        time: time / 1000,
        level: (priority & 7) as u8,
        source: source.into(),
        text: plain(rest.lines().next().unwrap_or_default()),
    })
}

/// One line of the journal's JSON, unless the kernel's log has it already.
fn journal(line: &str) -> Option<LogLine> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let field = |name: &str| value.get(name).and_then(|v| v.as_str());
    if field("_TRANSPORT") == Some("kernel") {
        return None;
    }
    let text = match value.get("MESSAGE")? {
        serde_json::Value::String(s) => plain(s),
        // Text with control characters comes as its bytes.
        serde_json::Value::Array(bytes) => {
            let bytes: Vec<u8> = bytes
                .iter()
                .filter_map(|b| u8::try_from(b.as_u64()?).ok())
                .collect();
            plain(&String::from_utf8_lossy(&bytes))
        }
        _ => return None,
    };
    let number = |name: &str| field(name).and_then(|v| v.parse::<u64>().ok());
    let source = field("SYSLOG_IDENTIFIER").or_else(|| field("_COMM"));
    Some(LogLine {
        time: number("__MONOTONIC_TIMESTAMP").unwrap_or(0) / 1000,
        level: number("PRIORITY").map_or(6, |p| p.min(7) as u8),
        source: plain(source.unwrap_or_default()),
        text,
    })
}

/// Collect both logs into `log`, each on a thread of its own, from now on.
pub fn follow(log: &Arc<Log>) -> io::Result<()> {
    let to = Arc::clone(log);
    std::thread::Builder::new()
        .name("kernel-log".into())
        .spawn(move || {
            if let Err(e) = follow_kernel(&to) {
                warn!(%e, "the kernel's log");
            }
        })?;
    let to = Arc::clone(log);
    std::thread::Builder::new()
        .name("journal".into())
        .spawn(move || {
            let mut before = "--lines=1000";
            loop {
                match follow_journal(&to, before) {
                    // What was read once is not read again.
                    Ok(true) => before = "--lines=0",
                    Ok(false) => {}
                    Err(e) => debug!(%e, "the journal"),
                }
                std::thread::sleep(AGAIN);
            }
        })?;
    Ok(())
}

fn follow_kernel(log: &Log) -> io::Result<()> {
    let mut file = File::open("/dev/kmsg")?;
    // A read gives one record.
    let mut record = [0; 8192];
    loop {
        match file.read(&mut record) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                if let Some(line) = kernel(&String::from_utf8_lossy(&record[..n])) {
                    log.push(line);
                }
            }
            // Records were overwritten before they were read; the next read goes on after them.
            Err(e) if e.raw_os_error() == Some(nix::errno::Errno::EPIPE as i32) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Until the journal's program ends. Whether it had anything.
fn follow_journal(log: &Log, before: &str) -> io::Result<bool> {
    let mut child = Command::new("journalctl")
        .args(["--follow", "--boot", before, "--output=json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut any = false;
    if let Some(out) = child.stdout.take() {
        let mut out = BufReader::new(out);
        let mut line = Vec::new();
        while out.read_until(b'\n', &mut line)? > 0 {
            any = true;
            if let Some(line) = journal(&String::from_utf8_lossy(&line)) {
                log.push(line);
            }
            line.clear();
        }
    }
    child.wait()?;
    Ok(any)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kernel_record() {
        let line = kernel("4,812,8123456,-;eth0: link down\n SUBSYSTEM=net\n").unwrap();
        assert_eq!((line.time, line.level), (8123, 4));
        assert_eq!(
            (line.source.as_str(), line.text.as_str()),
            ("kernel", "eth0: link down")
        );
        // 30: a program's (facility 3), for information.
        let line = kernel("30,1,5,-;init: hello").unwrap();
        assert_eq!((line.level, line.source.as_str()), (6, ""));
        assert_eq!(kernel("nonsense"), None);
    }

    /// BOOT-007-a, and that the kernel's lines do not come twice.
    #[test]
    fn a_journal_line() {
        let line = journal(
            r#"{"MESSAGE":[104,105,27,91,109],"PRIORITY":"3","SYSLOG_IDENTIFIER":"sshd","__MONOTONIC_TIMESTAMP":"2000000"}"#,
        )
        .unwrap();
        assert_eq!(line.text, "hi [m");
        assert_eq!((line.time, line.level), (2000, 3));
        assert_eq!(line.source, "sshd");
        assert_eq!(journal(r#"{"MESSAGE":"x","_TRANSPORT":"kernel"}"#), None);
        assert_eq!(journal(r#"{"MESSAGE":null}"#), None);
        assert_eq!(plain(&"x".repeat(2000)).len(), LONGEST);
    }

    #[test]
    fn the_last_lines_are_kept() {
        let log = Log::default();
        for i in 0..KEPT as u64 + 10 {
            log.push(LogLine {
                time: i,
                level: 6,
                source: String::new(),
                text: String::new(),
            });
        }
        let (lines, next) = log.since(0);
        assert_eq!((lines[0].time, lines.len()), (10, AT_ONCE));
        assert_eq!(next, 10 + AT_ONCE as u64);
        let (lines, end) = log.since(KEPT as u64 + 8);
        assert_eq!((lines.len(), end), (2, KEPT as u64 + 10));
        assert_eq!(log.since(end), (Vec::new(), end));
    }
}
