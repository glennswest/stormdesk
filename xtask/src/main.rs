//! Dev tasks: `cargo xtask <task>`. `cargo xtask help` lists them.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

mod cursors;
mod drm_vm;
mod icons;
mod licences;
mod statics;

/// The cargo-deny release the build installs and `ci` expects (scripts/build.sh).
const CARGO_DENY_VERSION: &str = "0.22.3";

/// The licence Slint is used under (ADR-0002).
pub(crate) const SLINT_LICENCE: &str = "LicenseRef-Slint-Royalty-free-2.0";

const USAGE: &str = "\
usage: cargo xtask <task>

  ci                   everything the build checks: stubs, names, colours, icons, cursors,
                       Slint licence exceptions, licences, rustfmt, clippy, tests, drm-test, cargo-deny
  check-names          no denylisted third-party names in the tree (ADR-0005)
  check-colours        no literal colours or toolkit widgets in .slint files (THEME-003)
  check-icons          the icon theme follows the Icon Theme Specification (THEME-005)
  check-cursors        the cursor files are what `cursors` draws (THEME-006)
  cursors              draw the cursor theme into assets/icons/stormdesk/cursors
  icon-sheet <png>     draw every icon on one sheet
  check-stubs          no stub markers outside tests (scripts/check-stubs.sh)
  check-deny-slint     deny.toml's exceptions are Slint's royalty-free licence, for Slint only (ADR-0002)
  licences             write the licences of what stormdesk links, for its About views
  check-licences       the written licences match the dependencies
  check-static <dir>   the programs in <dir> are static and without C (ADR-0016, ADR-0017)
  drm-test             the DRM/KMS backend on a display, in a QEMU guest (COMP-001-b): with the
                       C libraries, and in Rust as it ships (ADR-0012), static (ADR-0016)
  run-nested           run the panel with sample windows in a window of the current session
  help                 this text";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn cargo(args: &[&str]) -> Result<()> {
    println!("==> cargo {}", args.join(" "));
    let st = Command::new(env!("CARGO"))
        .args(args)
        .current_dir(root())
        .status()?;
    if !st.success() {
        bail!("cargo {} failed", args.join(" "));
    }
    Ok(())
}

/// Directories never scanned: build output, VCS data, scratch.
fn skipped_dir(name: &str) -> bool {
    matches!(name, "target" | ".git" | "tmp")
}

/// A file under `vendor/` that upstream wrote: it keeps its authors' wording, so the name check
/// skips it. Files we add there carry our copyright header and are checked (#65).
fn vendored_upstream(path: &Path, text: &str) -> bool {
    let vendored = path
        .strip_prefix(root())
        .unwrap_or(path)
        .components()
        .next()
        .is_some_and(|c| c.as_os_str() == "vendor");
    vendored
        && !text
            .lines()
            .take(3)
            .any(|l| l.contains("the stormdesk authors"))
}

fn text_files() -> impl Iterator<Item = PathBuf> {
    walkdir::WalkDir::new(root())
        .into_iter()
        .filter_entry(|e| !skipped_dir(&e.file_name().to_string_lossy()))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.file_name()
                .is_none_or(|n| n != "name-denylist.sha256" && n != "Cargo.lock")
        })
}

fn sha256_hex(word: &str) -> String {
    Sha256::digest(word.to_lowercase().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Lines of `text` that contain a word whose hash is in `deny`, 1-based.
fn denylisted_lines(text: &str, deny: &HashSet<&str>) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            line.split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .any(|w| deny.contains(sha256_hex(w).as_str()))
        })
        .map(|(n, _)| n + 1)
        .collect()
}

fn parse_denylist(list: &str) -> HashSet<&str> {
    list.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

/// ADR-0005: fail if any word in the tree hashes to a denylisted name.
fn check_names() -> Result<()> {
    let list = std::fs::read_to_string(root().join("scripts/name-denylist.sha256"))
        .context("read denylist")?;
    let deny = parse_denylist(&list);
    let mut hits = 0;
    for path in text_files() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if vendored_upstream(&path, &text) {
            continue;
        }
        for n in denylisted_lines(&text, &deny) {
            println!("{}:{n}: denylisted name", path.display());
            hits += 1;
        }
    }
    if hits > 0 {
        bail!("{hits} denylisted name(s) found (ADR-0005)");
    }
    println!("check-names: ok");
    Ok(())
}

/// Whether a line of a .slint file has a literal colour outside a comment.
fn has_literal_colour(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or("");
    code.contains('#') || code.contains("rgb(") || code.contains("rgba(")
}

/// The one import of the toolkit's widgets allowed: the attribution Slint's licence names, and the
/// palette that gives it the light or dark logo (ADR-0002).
const SLINT_ATTRIBUTION: &str = r#"import { AboutSlint, Palette } from "std-widgets.slint";"#;

/// THEME-003: the toolkit's widgets bring their own style's colours; ours come from the tokens.
fn uses_toolkit_widgets(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or("");
    code.contains("std-widgets") && code.trim() != SLINT_ATTRIBUTION
}

/// THEME-003: no literal colours in .slint files (tokens only), and no toolkit widgets.
fn check_colours() -> Result<()> {
    let mut hits = 0;
    for path in text_files().filter(|p| p.extension().is_some_and(|e| e == "slint")) {
        let text = std::fs::read_to_string(&path)?;
        if windows_without_font(&text) {
            println!(
                "{}: a Window without `default-font-family: Tokens.font-family`",
                path.display()
            );
            hits += 1;
        }
        for (n, line) in text.lines().enumerate() {
            if has_literal_colour(line) {
                println!("{}:{}: literal colour", path.display(), n + 1);
                hits += 1;
            }
            if uses_toolkit_widgets(line) {
                println!(
                    "{}:{}: the toolkit's own widgets; use the theme's widgets.slint",
                    path.display(),
                    n + 1
                );
                hits += 1;
            }
        }
    }
    if hits > 0 {
        bail!(
            "{hits} literal colour(s), toolkit widget import(s) or window(s) without the theme's font in .slint files (THEME-003)"
        );
    }
    println!("check-colours: ok");
    Ok(())
}

/// Whether a window in this `.slint` text leaves its font to the system (#98).
fn windows_without_font(text: &str) -> bool {
    let windows = text.matches(" inherits Window {").count();
    text.matches("default-font-family: Tokens.font-family;")
        .count()
        < windows
}

/// No stubs (stormcentral#1455): the shared sweep script, so the build and the nightly sweep agree.
fn check_stubs() -> Result<()> {
    let st = Command::new("bash")
        .arg(root().join("scripts/check-stubs.sh"))
        .arg(root())
        .status()
        .context("run scripts/check-stubs.sh")?;
    if !st.success() {
        bail!("stub markers found");
    }
    Ok(())
}

/// Licence strings of every package in Cargo.lock, by crate name.
fn licences(metadata: &serde_json::Value) -> HashMap<String, String> {
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some((
                p["name"].as_str()?.to_string(),
                p["license"].as_str()?.to_string(),
            ))
        })
        .collect()
}

/// The licence exceptions in deny.toml: crate name and the licences granted to it.
fn exceptions(deny: &toml::Table) -> Vec<(String, Vec<String>)> {
    deny.get("licenses")
        .and_then(|l| l.get("exceptions"))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .map(|e| {
            let name = e
                .get("crate")
                .and_then(toml::Value::as_str)
                .unwrap_or_default();
            let allow = e
                .get("allow")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            (name.to_string(), allow)
        })
        .collect()
}

/// What is wrong with the exceptions: ADR-0002 allows only Slint's royalty-free licence, and only
/// for crates that offer it. cargo-deny itself fails an exception that matches no crate
/// (`unused-license-exception = "deny"`) and a Slint crate that has none.
fn exception_problems(
    exceptions: &[(String, Vec<String>)],
    licences: &HashMap<String, String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, allow) in exceptions {
        if allow.iter().any(|l| l != SLINT_LICENCE) || allow.is_empty() {
            problems.push(format!(
                "{name}: an exception may allow only {SLINT_LICENCE}, not {allow:?}"
            ));
        }
        match licences.get(name) {
            Some(l) if l.contains(SLINT_LICENCE) => {}
            Some(l) => problems.push(format!("{name}: not a Slint crate (licence {l})")),
            None => problems.push(format!("{name}: not in Cargo.lock")),
        }
    }
    problems
}

/// ADR-0002: Slint is used under its royalty-free licence, granted crate by crate in deny.toml, and to nothing
/// else.
fn check_deny_slint() -> Result<()> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1"])
        .current_dir(root())
        .output()
        .context("cargo metadata")?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let metadata: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let deny: toml::Table = toml::from_str(&std::fs::read_to_string(root().join("deny.toml"))?)?;
    let ex = exceptions(&deny);
    let problems = exception_problems(&ex, &licences(&metadata));
    for p in &problems {
        println!("deny.toml: {p}");
    }
    if !problems.is_empty() {
        bail!("deny.toml grants more than Slint's royalty-free licence to Slint (ADR-0002)");
    }
    println!("check-deny-slint: ok ({} Slint exceptions)", ex.len());
    Ok(())
}

fn cargo_deny() -> Result<()> {
    let found = Command::new(env!("CARGO"))
        .args(["deny", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        bail!(
            "cargo-deny is required: cargo install --locked cargo-deny@{CARGO_DENY_VERSION} \
             (scripts/build.sh does this on the build VM)"
        );
    }
    cargo(&["deny", "--locked", "check"])?;
    // The C-library features are not in the graph above, whose bans they break (ADR-0012).
    cargo(&[
        "deny",
        "--locked",
        "--all-features",
        "check",
        "advisories",
        "licenses",
        "sources",
    ])
}

fn ci() -> Result<()> {
    check_stubs()?;
    check_names()?;
    check_colours()?;
    icons::check(&root())?;
    cursors::check(&root())?;
    check_deny_slint()?;
    licences::check(&root())?;
    cargo(&["fmt", "--all", "--check"])?;
    // Clippy checks (metadata only); the tests compile everything once (stormcentral#1814).
    cargo(&[
        "clippy",
        "--locked",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ])?;
    cargo(&["test", "--locked", "--workspace"])?;
    // The C libraries' stand-ins, one by one: each must build beside the others in Rust.
    for feature in ["c-seat", "c-devices", "c-input", C_LIBRARIES] {
        cargo(&[
            "clippy",
            "--locked",
            "-p",
            "stormdesk-compositor",
            "--features",
            feature,
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ])?;
    }
    if drm_vm::available() {
        drm_test()?;
    } else {
        // Said out loud: the build VM has both, a developer's machine may not.
        println!("==> drm-test SKIPPED: it needs /dev/kvm and qemu-system-x86_64");
    }
    // Patched dependencies are not members: lint and test them on their own. fontique for its Rust
    // font configuration backend (#65); xkbcommon's tests are the compositor's (#83).
    cargo(&[
        "clippy",
        "--locked",
        "-p",
        "xkbcommon@0.8.0",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ])?;
    cargo(&[
        "clippy",
        "--locked",
        "-p",
        "fontique",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ])?;
    cargo(&["test", "--locked", "-p", "fontique", "--lib"])?;
    // MENU-006 is about the speed of what we ship.
    cargo(&[
        "test",
        "--locked",
        "--release",
        "-p",
        "stormdesk-model",
        "--lib",
        "menu_006",
        "--",
        "--nocapture",
    ])?;
    cargo_deny()
}

/// The compositor's feature for every C library it can still use in place of our own code (ADR-0012).
const C_LIBRARIES: &str = "c-libs";

/// The DRM/KMS backend in a guest with a display (#6): with the C libraries, then as it ships,
/// which must do the same (#83).
fn drm_test() -> Result<()> {
    for libraries in [drm_vm::Libraries::C, drm_vm::Libraries::Ours] {
        let mut build = vec![
            "build",
            "--locked",
            "-p",
            "stormdesk-compositor",
            "-p",
            "stormdesk-shell",
            "-p",
            "stormdesk-session",
            "-p",
            "stormdesk-settingsd",
            "-p",
            "stormdesk-notifyd",
            "-p",
            "stormdesk-bus",
            "-p",
            "stormdesk-settings",
            "-p",
            "stormdesk-login",
            "-p",
            "stormdesk-greeter",
            "-p",
            "stormdesk-early",
            "-p",
            "stormdesk-terminal",
            "--bins",
            "--examples",
        ];
        let feature = format!("stormdesk-compositor/{C_LIBRARIES}");
        let shipped = statics::arguments(&statics::stormrt(&root())?);
        if libraries == drm_vm::Libraries::C {
            build.extend(["--features", &feature]);
        } else {
            build.extend(shipped.iter().map(String::as_str));
        }
        cargo(&build)?;
        drm_vm::run(&root(), libraries)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let task = std::env::args().nth(1).unwrap_or_default();
    match task.as_str() {
        "ci" => ci(),
        "check-names" => check_names(),
        "check-colours" => check_colours(),
        "check-stubs" => check_stubs(),
        "check-icons" => icons::check(&root()),
        "check-cursors" => cursors::check(&root()),
        "cursors" => cursors::write(&root()),
        "icon-sheet" => {
            let out = std::env::args()
                .nth(2)
                .context("icon-sheet needs an output path")?;
            std::fs::write(&out, icons::sheet(&root())?).with_context(|| out.clone())
        }
        "check-static" => {
            let dir = std::env::args()
                .nth(2)
                .context("check-static needs a directory")?;
            statics::check(&root(), Path::new(&dir))
        }
        "drm-test" => drm_test(),
        "licences" => licences::write(&root()),
        "check-licences" => licences::check(&root()),
        "check-deny-slint" => check_deny_slint(),
        // The panel as a regular window, which needs no compositor of ours.
        "run-nested" => cargo(&["run", "-p", "stormdesk-shell", "--", "--window", "--demo"]),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denylist_matches_whole_words_case_insensitively() {
        let h = sha256_hex("forbidden");
        let deny: HashSet<&str> = [h.as_str()].into_iter().collect();
        assert_eq!(
            denylisted_lines("fine\nthe FORBIDDEN word\nforbiddenness", &deny),
            vec![2]
        );
    }

    #[test]
    fn denylist_file_ignores_comments_and_blanks() {
        let list = "# comment\n\nabc\n  def  \n";
        let d = parse_denylist(list);
        assert!(d.contains("abc") && d.contains("def") && d.len() == 2);
    }

    #[test]
    fn windows_name_their_font() {
        let window = "component A inherits Window {\n";
        let font = "default-font-family: Tokens.font-family;\n";
        assert!(windows_without_font(window));
        assert!(!windows_without_font(&format!("{window}{font}")));
        assert!(windows_without_font(&format!("{window}{font}{window}")));
    }

    #[test]
    fn literal_colours() {
        assert!(has_literal_colour("background: #fff;"));
        assert!(has_literal_colour("color: rgba(0,0,0,1);"));
        assert!(!has_literal_colour(
            "background: Tokens.surface-1; // was #fff"
        ));
    }

    #[test]
    fn toolkit_widgets() {
        assert!(uses_toolkit_widgets(
            r#"import { Button } from "std-widgets.slint";"#
        ));
        assert!(!uses_toolkit_widgets(
            r#"import { Button } from "widgets.slint"; // not std-widgets"#
        ));
        assert!(!uses_toolkit_widgets(SLINT_ATTRIBUTION));
    }

    #[test]
    fn scratch_and_build_dirs_are_skipped() {
        assert!(skipped_dir("target") && skipped_dir(".git") && skipped_dir("tmp"));
        assert!(!skipped_dir("crates"));
    }

    #[test]
    fn vendored_files_we_wrote_are_checked() {
        let upstream = root().join("vendor/x/src/lib.rs");
        assert!(vendored_upstream(
            &upstream,
            "// Copyright 2024 the Upstream Authors\n"
        ));
        assert!(!vendored_upstream(
            &upstream,
            "// Copyright 2026 the stormdesk authors\n"
        ));
        assert!(!vendored_upstream(
            &root().join("crates/x/src/lib.rs"),
            "// Copyright 2024 the Upstream Authors\n"
        ));
    }

    #[test]
    fn exceptions_only_grant_slints_licence_to_slint_crates() {
        let metadata = serde_json::json!({"packages": [
            {"name": "slint", "license": "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0"},
            {"name": "serde", "license": "MIT OR Apache-2.0"},
        ]});
        let lic = licences(&metadata);
        let deny: toml::Table = toml::from_str(
            "[[licenses.exceptions]]\ncrate = \"slint\"\nallow = [\"LicenseRef-Slint-Royalty-free-2.0\"]\n\
             [[licenses.exceptions]]\ncrate = \"serde\"\nallow = [\"LicenseRef-Slint-Royalty-free-2.0\"]\n\
             [[licenses.exceptions]]\ncrate = \"slint\"\nallow = [\"GPL-3.0-only\"]\n\
             [[licenses.exceptions]]\ncrate = \"gone\"\nallow = [\"LicenseRef-Slint-Royalty-free-2.0\"]\n",
        )
        .unwrap();
        let p = exception_problems(&exceptions(&deny), &lic);
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(p[0].starts_with("serde: not a Slint crate"));
        assert!(p[1].starts_with("slint: an exception may allow only LicenseRef-Slint"));
        assert!(p[2].starts_with("gone: not in Cargo.lock"));
    }

    #[test]
    fn build_script_pins_the_same_cargo_deny() {
        let script = std::fs::read_to_string(root().join("scripts/build.sh")).unwrap();
        assert!(script.contains(&format!("CARGO_DENY_VERSION={CARGO_DENY_VERSION}")));
    }

    /// The real deny.toml parses and grants Slint's licence to Slint itself.
    #[test]
    fn repo_deny_toml_parses() {
        let deny: toml::Table =
            toml::from_str(&std::fs::read_to_string(root().join("deny.toml")).unwrap()).unwrap();
        let ex = exceptions(&deny);
        assert!(
            ex.iter()
                .any(|(c, a)| c == "slint" && a == &[SLINT_LICENCE])
        );
    }
}
