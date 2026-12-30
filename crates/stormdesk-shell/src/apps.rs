//! The desktop entries the menu shows and the window list resolves app-ids with (WLIST-010): read from
//! the XDG data directories, the most important first ([`stormdesk_model::apps`]), and again when
//! something in them changes (MENU-009).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fd::OwnedFd;
use rustix::fs::inotify::{self, WatchFlags};
use stormdesk_model::apps::AppIndex;
use stormdesk_open::entries::MAX_DEPTH;
pub use stormdesk_open::entries::{dirs, load, read_dir};
use tracing::{debug, warn};

/// How long after the first change the entries are read again: a package brings several files.
const SETTLE: Duration = Duration::from_millis(300);

/// MENU-009: read the entries in `dirs`, and hand them to `changed` on a thread of its own each time
/// something there changes, until it returns false. The ones there now are returned.
pub fn follow(
    dirs: Vec<PathBuf>,
    changed: impl Fn(AppIndex) -> bool + Send + 'static,
) -> io::Result<AppIndex> {
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC)?;
    // Watched before they are read, so that no change falls between.
    watch(&fd, &dirs);
    let now = load(&dirs);
    std::thread::Builder::new()
        .name("desktop-entries".into())
        .spawn(move || {
            let mut events = [0u8; 4096];
            loop {
                match rustix::io::read(&fd, &mut events) {
                    Ok(_) => {}
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(e) => {
                        warn!(%e, "desktop entries are no longer watched");
                        return;
                    }
                }
                std::thread::sleep(SETTLE);
                watch(&fd, &dirs);
                if !changed(load(&dirs)) {
                    return;
                }
            }
        })?;
    Ok(now)
}

/// Watch `dirs` and what is below them. For one that is not there, the nearest directory above it
/// that is, to hear when it comes. Watching a directory again changes nothing.
fn watch(fd: &OwnedFd, dirs: &[PathBuf]) {
    let add = |dir: &Path, what: WatchFlags| {
        if let Err(e) = inotify::add_watch(fd, dir, what | WatchFlags::ONLYDIR) {
            debug!(%e, dir = %dir.display(), "not watched");
        }
    };
    let comes = WatchFlags::CREATE | WatchFlags::MOVED_TO;
    let any = comes | WatchFlags::DELETE | WatchFlags::MOVED_FROM | WatchFlags::CLOSE_WRITE;
    let mut below: Vec<(PathBuf, usize)> = Vec::new();
    for dir in dirs {
        if dir.is_dir() {
            below.push((dir.clone(), 0));
        } else if let Some(above) = dir.ancestors().skip(1).find(|d| d.is_dir()) {
            add(above, comes);
        }
    }
    while let Some((dir, depth)) = below.pop() {
        add(&dir, any);
        if depth < MAX_DEPTH
            && let Ok(read) = std::fs::read_dir(&dir)
        {
            let subdirs = read.filter_map(|e| e.ok().map(|e| e.path()));
            below.extend(subdirs.filter(|p| p.is_dir()).map(|p| (p, depth + 1)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MENU-009: entries that come and go are seen within 2 s, in a directory that was not there too.
    #[test]
    fn menu_009_entries_added_and_removed_are_seen() {
        let root = std::env::temp_dir().join(format!("sd-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (user, system) = (root.join("user/applications"), root.join("system"));
        std::fs::create_dir_all(&system).unwrap();
        let entry = "[Desktop Entry]\nType=Application\nName=x\nExec=x\n";
        std::fs::write(system.join("first.desktop"), entry).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let now = follow(vec![user.clone(), system.clone()], move |i| {
            tx.send(i).is_ok()
        })
        .unwrap();
        assert_eq!(now.len(), 1);
        let within = |count: usize| {
            let end = std::time::Instant::now() + Duration::from_secs(2);
            while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
                if rx.recv_timeout(left).is_ok_and(|i| i.len() == count) {
                    return true;
                }
            }
            false
        };
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join("second.desktop"), entry).unwrap();
        assert!(within(2), "added in a new directory");
        // The settling time is over and the new directory is watched itself.
        std::fs::write(user.join("third.desktop"), entry).unwrap();
        assert!(within(3), "added");
        std::fs::remove_file(system.join("first.desktop")).unwrap();
        assert!(within(2), "removed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_entries_and_subdirectories_in_order() {
        let root = std::env::temp_dir().join(format!("sd-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (user, system) = (root.join("user"), root.join("system"));
        std::fs::create_dir_all(user.join("vendor")).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        let entry =
            |name: &str| format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n");
        std::fs::write(user.join("editor.desktop"), entry("Mine")).unwrap();
        std::fs::write(user.join("vendor/tool.desktop"), entry("Tool")).unwrap();
        std::fs::write(user.join("notes.txt"), "not an entry").unwrap();
        std::fs::write(system.join("editor.desktop"), entry("System")).unwrap();
        let mut index = AppIndex::new();
        read_dir(&mut index, &user, &user, None, 0);
        read_dir(&mut index, &system, &system, None, 0);
        assert_eq!(index.resolve("editor", "").name, "Mine");
        assert_eq!(index.resolve("vendor-tool", "").name, "Tool");
        assert_eq!(index.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
