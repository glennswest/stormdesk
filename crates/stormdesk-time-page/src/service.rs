//! The system's time service: a Unix socket that takes one line and answers with one of JSON (#117). The
//! service decides who may change something.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use chrono::NaiveDateTime;
use serde_json::Value;

/// Where the service listens.
pub const SOCKET: &str = "/run/lite/timedate.sock";

/// How long it has to answer.
const ANSWER: Duration = Duration::from_secs(10);

/// The longest answer read: the list of zones has some 10 KiB.
const LONGEST: u64 = 1 << 20;

/// How many zones a search shows.
const SHOWN: usize = 4;

/// What the service says of the clock.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub zone: String,
    pub network: bool,
    pub synchronized: bool,
}

/// Send `line`, and read the answer. The error is what the page says.
pub fn ask(socket: &Path, line: &str) -> Result<Value, String> {
    let io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            "this system has no time service.".to_owned()
        }
        _ => e.to_string(),
    };
    let mut stream = UnixStream::connect(socket).map_err(io)?;
    stream.set_read_timeout(Some(ANSWER)).map_err(io)?;
    stream.set_write_timeout(Some(ANSWER)).map_err(io)?;
    stream
        .write_all(format!("{line}\n").as_bytes())
        .map_err(io)?;
    let mut answer = String::new();
    BufReader::new(stream.take(LONGEST))
        .read_line(&mut answer)
        .map_err(io)?;
    let answer: Value = serde_json::from_str(&answer)
        .map_err(|_| "the time service did not answer as it should.".to_owned())?;
    if answer["ok"] == Value::Bool(true) {
        return Ok(answer);
    }
    Err(answer["error"]
        .as_str()
        .unwrap_or("the time service refused.")
        .to_owned())
}

/// How the clock is set now.
pub fn status(socket: &Path) -> Result<Status, String> {
    let answer = ask(socket, "status")?;
    let s = &answer["status"];
    let is = |name: &str| s[name] == Value::Bool(true);
    Ok(Status {
        zone: s["Timezone"].as_str().unwrap_or("UTC").into(),
        network: is("NTP"),
        synchronized: is("NTPSynchronized"),
    })
}

/// The time zones there are.
pub fn zones(socket: &Path) -> Result<Vec<String>, String> {
    let answer = ask(socket, "list-timezones")?;
    let all = answer["timezones"].as_array().map(Vec::as_slice);
    Ok(all
        .unwrap_or_default()
        .iter()
        .filter_map(|z| z.as_str().map(str::to_owned))
        .collect())
}

/// The zones that have every word of `text`, those of which a part begins with it first.
pub fn found<'a>(zones: &'a [String], text: &str) -> Vec<&'a String> {
    let plain = |s: &str| s.to_lowercase().replace('_', " ");
    let text = plain(text.trim());
    if text.is_empty() {
        return Vec::new();
    }
    let mut all: Vec<&String> = zones
        .iter()
        .filter(|z| text.split_whitespace().all(|w| plain(z).contains(w)))
        .collect();
    all.sort_by_key(|z| !plain(z).split('/').any(|part| part.starts_with(&text)));
    all.truncate(SHOWN);
    all
}

/// How far `zone` is from UTC now, as `UTC-06:00`. The system's own `date` knows the rules of every zone;
/// empty where there is none.
pub fn offset(zone: &str) -> String {
    let out = Command::new("date").arg("+%:z").env("TZ", zone).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    text.ok()
        .filter(|t| t.starts_with(['+', '-']))
        .map(|t| format!("UTC{t}"))
        .unwrap_or_default()
}

/// The date and time a person wrote, as the service takes it.
pub fn written(text: &str) -> Option<String> {
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(text.trim(), f).ok())
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use super::*;

    /// A service that answers each connection with the next of `answers`, and gives back what it was sent.
    pub fn service(
        name: &str,
        answers: &[&str],
    ) -> (PathBuf, std::thread::JoinHandle<Vec<String>>) {
        let path = std::env::temp_dir().join(format!("sd-time-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let answers: Vec<String> = answers.iter().map(|a| format!("{a}\n")).collect();
        let thread = std::thread::spawn(move || {
            let mut lines = Vec::new();
            for a in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                stream.write_all(a.as_bytes()).unwrap();
                lines.push(line);
            }
            lines
        });
        (path, thread)
    }

    /// SET-015-a.
    #[test]
    fn set_015_a_the_service_is_asked_and_told() {
        let (path, thread) = service(
            "asked",
            &[
                r#"{"ok":true,"status":{"Timezone":"America/Chicago","NTP":true,"NTPSynchronized":false}}"#,
                r#"{"ok":true,"timezones":["Africa/Abidjan","America/Chicago"]}"#,
                r#"{"ok":false,"error":"only an administrator may"}"#,
                "nonsense",
            ],
        );
        let is = Status {
            zone: "America/Chicago".into(),
            network: true,
            synchronized: false,
        };
        assert_eq!(status(&path), Ok(is));
        assert_eq!(zones(&path).unwrap(), ["Africa/Abidjan", "America/Chicago"]);
        let refused = ask(&path, "set-ntp false").unwrap_err();
        assert_eq!(refused, "only an administrator may");
        assert!(ask(&path, "status").is_err());
        let lines = thread.join().unwrap();
        assert_eq!(
            lines,
            [
                "status\n",
                "list-timezones\n",
                "set-ntp false\n",
                "status\n"
            ]
        );
        std::fs::remove_file(&path).unwrap();
        assert!(
            ask(&path, "status")
                .unwrap_err()
                .contains("no time service")
        );
    }

    #[test]
    fn a_zone_is_found_by_its_city() {
        let all: Vec<String> = [
            "America/New_York",
            "America/North_Dakota/New_Salem",
            "Asia/Tokyo",
            "Europe/Berlin",
        ]
        .map(Into::into)
        .into();
        assert_eq!(found(&all, "new york"), ["America/New_York"]);
        assert_eq!(found(&all, "TOK"), ["Asia/Tokyo"]);
        assert_eq!(found(&all, "america new").len(), 2);
        assert!(found(&all, " ").is_empty() && found(&all, "mars").is_empty());
        let part_first = [
            "America/Porto_Velho",
            "Africa/Porto-Novo",
            "Europe/Lisporto",
        ];
        let part_first: Vec<String> = part_first.map(Into::into).into();
        assert_eq!(found(&part_first, "porto")[2], "Europe/Lisporto");
    }

    #[test]
    fn a_zone_has_its_offset() {
        // It has no summer time.
        assert_eq!(offset("Asia/Tokyo"), "UTC+09:00");
        assert_eq!(offset("UTC"), "UTC+00:00");
    }

    #[test]
    fn a_time_by_hand_is_checked() {
        let is = |t: &str| written(t);
        assert_eq!(is("2026-12-31 18:30").unwrap(), "2026-12-31 18:30:00");
        assert_eq!(is(" 2026-12-31 18:30:05 ").unwrap(), "2026-12-31 18:30:05");
        assert_eq!(is("2026-02-30 18:30"), None);
        assert_eq!(is("18:30"), None);
        assert_eq!(is("2026-12-31 18:30\nset-ntp true"), None);
    }
}
