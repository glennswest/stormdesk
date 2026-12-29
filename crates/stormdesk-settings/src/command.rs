//! The settings as a command, for scripts and a shell from afar (SET-012): `list`, `get KEY` and
//! `set KEY VALUE`, which need the user's session bus and no display; and the monitors (SET-014).

use anyhow::{Context as _, bail};
use stormdesk_platform::settings::{get_and_wait, store_and_wait};
use stormdesk_proto::settings::{KEYS, Key, Kind, key};

use crate::displays_page::Files;
use crate::monitors::{self, Change};

/// What the program was called for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    List,
    Get(&'static str),
    /// A key and a value it accepts.
    Set(&'static str, String),
    Monitors,
    /// A monitor's connector and what to change on it.
    Monitor(String, Vec<Change>),
}

const USAGE: &str = "usage: stormdesk-settings [--dark | --page NAME]
       stormdesk-settings list
       stormdesk-settings get KEY
       stormdesk-settings set KEY VALUE
       stormdesk-settings monitors
       stormdesk-settings monitor NAME [mode=WIDTHxHEIGHT[@HZ]] [scale=NUMBER]
                                       [rotation=normal|left|right|upside-down] [primary]";

/// The values `k` accepts, in words.
fn accepted(k: &Key) -> String {
    match &k.kind {
        Kind::Bool => "true, false".into(),
        Kind::Int { min, max } => format!("{min} to {max}"),
        Kind::Choice(all) => all.join(", "),
        Kind::Str => "any text".into(),
    }
}

fn known(id: &str) -> anyhow::Result<&'static Key> {
    key(id).with_context(|| {
        format!("there is no setting \"{id}\"; stormdesk-settings list has them all")
    })
}

impl Command {
    /// The command in `args`, the program's name left out; `None` where they ask for the window.
    pub fn parse(args: &[String]) -> anyhow::Result<Option<Self>> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(Some(match args[..] {
            [] | ["--dark"] | ["--page", _] => return Ok(None),
            ["list"] => Self::List,
            ["get", id] => Self::Get(known(id)?.id),
            ["set", id, value] => {
                let k = known(id)?;
                if k.parse(value).is_none() {
                    bail!("{id} cannot be \"{value}\"; it can be: {}", accepted(k));
                }
                Self::Set(k.id, value.into())
            }
            ["monitors"] => Self::Monitors,
            ["monitor", name, ref changes @ ..] if !changes.is_empty() => {
                let changes: anyhow::Result<Vec<Change>> =
                    changes.iter().map(|c| Change::parse(c)).collect();
                Self::Monitor(name.into(), changes?)
            }
            _ => bail!("{USAGE}"),
        }))
    }

    /// Do it. What there is to print.
    pub fn run(&self, files: &Files) -> anyhow::Result<String> {
        let get = |id: &str| -> anyhow::Result<String> {
            get_and_wait(id)?.with_context(|| format!("asking for {id}"))
        };
        Ok(match self {
            Self::List => {
                let mut out = String::new();
                for k in KEYS {
                    out += &format!("{} = {}  ({})\n", k.id, get(k.id)?, accepted(k));
                }
                out
            }
            Self::Get(id) => get(id)? + "\n",
            Self::Set(id, value) => {
                store_and_wait(id, value)?.with_context(|| format!("setting {id}"))?;
                String::new()
            }
            Self::Monitors => monitors::list(monitors::connect()?, files)?,
            Self::Monitor(name, changes) => {
                monitors::set(monitors::connect()?, files, name, changes)?;
                String::new()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> anyhow::Result<Option<Command>> {
        let args: Vec<String> = line.split_whitespace().map(Into::into).collect();
        Command::parse(&args)
    }

    /// SET-012-a.
    #[test]
    fn set_012_a_only_what_a_key_accepts() {
        assert_eq!(parse("").unwrap(), None);
        assert_eq!(parse("--dark").unwrap(), None);
        assert_eq!(parse("--page Panel").unwrap(), None);
        assert_eq!(parse("list").unwrap(), Some(Command::List));
        assert_eq!(
            parse("get appearance.text-size").unwrap(),
            Some(Command::Get("appearance.text-size"))
        );
        assert_eq!(
            parse("set panel.height 48").unwrap(),
            Some(Command::Set("panel.height", "48".into()))
        );
        assert_eq!(parse("monitors").unwrap(), Some(Command::Monitors));
        assert_eq!(
            parse("monitor DP-1 scale=1.5 primary").unwrap(),
            Some(Command::Monitor(
                "DP-1".into(),
                vec![Change::Scale(1.5), Change::Primary]
            ))
        );
        let why = |line: &str| parse(line).unwrap_err().to_string();
        assert!(why("set panel.height 480").contains("24 to 64"));
        assert!(why("set appearance.pointer-size tiny").contains("small, medium"));
        assert!(why("get no.such").contains("no setting"));
        assert!(why("set panel.height").starts_with("usage"));
        assert!(why("monitor DP-1").starts_with("usage"));
    }
}
