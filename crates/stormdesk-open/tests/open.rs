//! SESS-010: the program itself, with applications that write down what they were given.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct System(PathBuf);

impl System {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("sd-open-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in ["bin", "config", "data/applications", "data/mime", "files"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("data/mime/globs2"), "50:text/html:*.html\n").unwrap();
        Self(root)
    }

    /// An application whose program writes its arguments to `<name>.log`.
    fn app(&self, name: &str, args: &str, types: &str) {
        let program = self.0.join("bin").join(name);
        let log = self.0.join(name);
        // Moved into place when whole.
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$XDG_ACTIVATION_TOKEN\" \"$@\" > {0}.new\nmv {0}.new {0}.log\n",
            log.display()
        );
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            self.0.join(format!("data/applications/{name}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name} {args}\nMimeType={types}\n"),
        )
        .unwrap();
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join("files").join(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn open(&self, target: impl AsRef<std::ffi::OsStr>) -> i32 {
        let bin = self.0.join("bin");
        Command::new(env!("CARGO_BIN_EXE_stormdesk-open"))
            .arg(target)
            .current_dir(self.0.join("files"))
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_CONFIG_DIRS", self.0.join("none"))
            .env("XDG_DATA_HOME", self.0.join("none"))
            .env("XDG_DATA_DIRS", self.0.join("data"))
            .env("XDG_CURRENT_DESKTOP", "stormdesk")
            .env("XDG_ACTIVATION_TOKEN", "token-7")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .status()
            .unwrap()
            .code()
            .unwrap()
    }

    /// What `name` was given, once it has run.
    fn given(&self, name: &str) -> Vec<String> {
        let log = self.0.join(format!("{name}.log"));
        let end = Instant::now() + Duration::from_secs(10);
        while !log.exists() {
            assert!(Instant::now() < end, "{name} did not run");
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = fs::read_to_string(&log).unwrap();
        fs::remove_file(log).unwrap();
        text.lines().map(str::to_owned).collect()
    }

    fn list(&self, at: &str, text: &str) {
        fs::write(self.0.join(at), text).unwrap();
    }
}

impl Drop for System {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// SESS-010-a.
#[test]
fn sess_010_a_files_and_urls_go_to_their_default_application() {
    let s = System::new("default");
    s.app("aaa", "%f", "text/html;");
    s.app("browser", "--new %U", "text/html;x-scheme-handler/https;");
    s.app("editor", "%F", "text/plain;");
    let page = s.file("a page; $(x).html", "<p>");
    // The desktop's own list, as a browser's package brings it.
    s.list(
        "data/applications/stormdesk-mimeapps.list",
        "[Default Applications]\ntext/html=browser.desktop\n",
    );
    assert_eq!(s.open(&page), 0);
    let url = format!(
        "file://{}/a%20page%3B%20%24%28x%29.html",
        text(page.parent().unwrap())
    );
    // The token goes along, so that the window may take focus (COMP-005).
    assert_eq!(s.given("browser"), ["token-7", "--new", &url]);
    // The user's own choice comes first, and gets a path, as it asks for one.
    s.list(
        "config/mimeapps.list",
        "[Default Applications]\ntext/html=aaa.desktop\n",
    );
    assert_eq!(s.open(&url), 0);
    assert_eq!(s.given("aaa"), ["token-7", &text(&page)]);
    assert_eq!(s.open("https://example.org/?a=b&c"), 0);
    assert_eq!(
        s.given("browser"),
        ["token-7", "--new", "https://example.org/?a=b&c"]
    );
    // No pattern has this name: it is text by what is in it. A path may be relative.
    let notes = s.file("-notes", "hello\n");
    assert_eq!(s.open("./-notes"), 0);
    assert!(s.given("editor")[1].ends_with("/-notes"));
    assert_eq!(s.open(notes), 0);
    assert!(s.given("editor")[1].starts_with('/'));
}

/// SESS-010-c.
#[test]
fn sess_010_c_what_cannot_be_opened_is_said_and_never_run() {
    let s = System::new("refused");
    s.app("editor", "%f", "text/plain;x-scheme-handler/gopher;");
    assert_eq!(s.open("missing.txt"), 2);
    assert_eq!(s.open("file://elsewhere/x"), 2);
    assert_eq!(s.open("https://example.org"), 3);
    // It takes files only.
    assert_eq!(s.open("gopher://example.org"), 3);
    let ran = s.0.join("ran");
    let program = s.file("tool", &format!("\0#!/bin/sh\ntouch {}\n", ran.display()));
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(s.open(program), 3);
    // A script that can be run is a text to read.
    let script = s.file("script", &format!("#!/bin/sh\ntouch {}\n", ran.display()));
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(s.open(&script), 0);
    assert_eq!(s.given("editor")[1], text(&script));
    assert!(!ran.exists());
}
