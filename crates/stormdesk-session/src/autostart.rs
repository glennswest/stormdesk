//! SESS-002: the programs started with the session, from the desktop entries in the `autostart`
//! directories (freedesktop.org Desktop Application Autostart Specification).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use tracing::warn;

const DESKTOP: &str = "stormdesk";

/// The commands of the entries in `dirs`, most important directory first: of files with the same
/// name only the first counts, even when it says not to start.
pub fn commands(dirs: &[PathBuf]) -> Vec<Vec<String>> {
    let mut seen = HashSet::new();
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for dir in dirs {
        let Ok(files) = fs::read_dir(dir) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.ends_with(".desktop") && seen.insert(name.clone()) {
                entries.push((name, f.path()));
            }
        }
    }
    entries.sort();
    entries
        .iter()
        .filter_map(|(_, path)| match fs::read_to_string(path) {
            Ok(entry) => command(&entry),
            Err(e) => {
                warn!(entry = %path.display(), %e, "autostart");
                None
            }
        })
        .collect()
}

/// The command of one entry, unless it is not to start here.
fn command(entry: &str) -> Option<Vec<String>> {
    let get = |key: &str| {
        let mut group = "";
        entry.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with('[') {
                group = l;
            }
            let (k, v) = l.split_once('=')?;
            (group == "[Desktop Entry]" && k.trim_end() == key).then(|| v.trim_start().to_owned())
        })
    };
    let named = |list: Option<String>| list.map(|l| l.split(';').any(|d| d == DESKTOP));
    if get("Hidden").as_deref() == Some("true")
        || named(get("OnlyShowIn")) == Some(false)
        || named(get("NotShowIn")) == Some(true)
    {
        return None;
    }
    if let Some(program) = get("TryExec")
        && !installed(&program)
    {
        return None;
    }
    let words = split(&get("Exec")?)?;
    (!words.is_empty()).then_some(words)
}

fn installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

/// The words of an `Exec` value, without its field codes; `None` when a quote is not closed.
fn split(exec: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().push(chars.next()?),
            ' ' | '\t' if !quoted => words.extend(word.take()),
            '%' if !quoted => {
                if chars.next()? == '%' {
                    word.get_or_insert_default().push('%');
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    (!quoted).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_words() {
        let words = |s| split(s).unwrap();
        assert_eq!(
            words("prog -a  \"two words\" %U"),
            ["prog", "-a", "two words"]
        );
        assert_eq!(
            words(r#"prog "a \"b\" \\c" 5%%"#),
            ["prog", r#"a "b" \c"#, "5%"]
        );
        assert_eq!(split("prog \"open"), None);
    }

    #[test]
    fn who_starts() {
        let entry = |extra: &str| {
            command(&format!(
                "[Desktop Entry]\nExec=prog\n{extra}\n[Desktop Action x]\nHidden=true\n"
            ))
        };
        assert!(entry("").is_some());
        assert!(entry("OnlyShowIn=other;stormdesk;").is_some());
        for no in [
            "Hidden=true",
            "OnlyShowIn=other;",
            "NotShowIn=stormdesk;",
            "TryExec=/there/is/no/such/program",
        ] {
            assert!(entry(no).is_none(), "{no}");
        }
    }

    #[test]
    fn the_users_entry_replaces_the_systems() {
        let dir = std::env::temp_dir().join(format!("stormdesk-autostart-{}", std::process::id()));
        let (user, system) = (dir.join("user"), dir.join("system"));
        for (d, f, text) in [
            (&user, "a.desktop", "[Desktop Entry]\nHidden=true\nExec=a\n"),
            (&system, "a.desktop", "[Desktop Entry]\nExec=a\n"),
            (&system, "b.desktop", "[Desktop Entry]\nExec=b\n"),
            (&system, "c.txt", "[Desktop Entry]\nExec=c\n"),
        ] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join(f), text).unwrap();
        }
        assert_eq!(commands(&[user, system]), [["b"]]);
        fs::remove_dir_all(dir).unwrap();
    }
}
