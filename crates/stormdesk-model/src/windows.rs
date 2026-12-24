//! Window list model: grouping by app (WLIST-001), pinned and running apps in one strip
//! (WLIST-002), click policy (WLIST-003), middle-click (WLIST-004), the right-click menu
//! (WLIST-005), urgency (WLIST-006), drag to reorder (WLIST-008) and the workspace filter
//! (WLIST-009).

use stormdesk_proto::ipc::{WindowId, WorkspaceId};

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: WindowId,
    pub app_id: String,
    pub title: String,
    pub workspace: WorkspaceId,
    pub minimized: bool,
    pub urgent: bool,
}

/// What the shell should ask the compositor to do after a click on a window-list button.
#[derive(Debug, Clone, PartialEq)]
pub enum ClickAction {
    Focus(WindowId),
    Minimize(WindowId),
    ShowPicker(Vec<WindowId>),
    Launch(String),
}

/// One line of a group's right-click menu (WLIST-005), top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuItem {
    /// A window of the group, by title, most recently used first: focuses it.
    Window {
        id: WindowId,
        title: String,
    },
    /// Start a new instance of the app.
    NewWindow,
    Pin,
    Unpin,
    /// Ask every window of the group to close.
    CloseAll(Vec<WindowId>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group<'a> {
    pub app_id: &'a str,
    /// Windows in most-recently-used order.
    pub windows: Vec<&'a Window>,
    pub pinned: bool,
    /// WLIST-006: a window of the group asked for attention and has not been focused since.
    pub urgent: bool,
}

impl Group<'_> {
    /// WLIST-002: the app has a window open (a pinned app shows this as its running indicator).
    pub fn running(&self) -> bool {
        !self.windows.is_empty()
    }
}

#[derive(Debug, Default)]
pub struct WindowList {
    /// All windows, most-recently-used first.
    mru: Vec<Window>,
    focused: Option<WindowId>,
    pinned: Vec<String>,
    /// WLIST-008: the strip's order by app-id, as the user arranged it. Apps not in it follow,
    /// in the order their first window opened.
    order: Vec<String>,
}

impl WindowList {
    pub fn add(&mut self, w: Window) {
        self.mru.insert(0, w);
    }

    pub fn remove(&mut self, id: WindowId) {
        self.mru.retain(|w| w.id != id);
        if self.focused == Some(id) {
            self.focused = None;
        }
    }

    pub fn focus(&mut self, id: WindowId) {
        if let Some(pos) = self.mru.iter().position(|w| w.id == id) {
            let mut w = self.mru.remove(pos);
            w.minimized = false;
            w.urgent = false;
            self.mru.insert(0, w);
            self.focused = Some(id);
        }
    }

    /// Mark `id` minimized; it no longer has focus.
    pub fn minimize(&mut self, id: WindowId) {
        if let Some(w) = self.mru.iter_mut().find(|w| w.id == id) {
            w.minimized = true;
        }
        if self.focused == Some(id) {
            self.focused = None;
        }
    }

    /// Every window, most recently used first.
    pub fn windows(&self) -> &[Window] {
        &self.mru
    }

    /// The window with keyboard focus, as the list last heard.
    pub fn focused(&self) -> Option<WindowId> {
        self.focused
    }

    /// Take the compositor's view of the windows: those it no longer has go, new ones are added
    /// as the most recent, the others keep their place in the most-recently-used order with
    /// their title, app and state brought up to date; then `focused` is focused.
    pub fn sync(&mut self, windows: Vec<Window>, focused: Option<WindowId>) {
        self.mru.retain(|w| windows.iter().any(|n| n.id == w.id));
        for n in windows {
            match self.mru.iter_mut().find(|w| w.id == n.id) {
                Some(w) => *w = n,
                None => self.mru.insert(0, n),
            }
        }
        match focused {
            Some(id) if self.focused != Some(id) => self.focus(id),
            Some(_) => {}
            None => self.focused = None,
        }
    }

    pub fn set_pinned(&mut self, pinned: Vec<String>) {
        self.pinned = pinned;
    }

    pub fn pinned(&self) -> &[String] {
        &self.pinned
    }

    /// Pin `app_id`: it stays in the strip with no window open (WLIST-002, WLIST-005).
    pub fn pin(&mut self, app_id: &str) {
        if !self.is_pinned(app_id) {
            self.pinned.push(app_id.to_string());
        }
    }

    pub fn unpin(&mut self, app_id: &str) {
        self.pinned.retain(|p| p != app_id);
    }

    pub fn is_pinned(&self, app_id: &str) -> bool {
        self.pinned.iter().any(|p| p == app_id)
    }

    pub fn set_order(&mut self, order: Vec<String>) {
        self.order = order;
    }

    /// The strip's order to keep (WLIST-008): the apps that are pinned or have a window, in the
    /// order they show.
    pub fn order(&self) -> Vec<String> {
        self.strip(WorkspaceId(0), true)
    }

    /// The app-ids of the strip, left to right.
    fn strip(&self, workspace: WorkspaceId, all_workspaces: bool) -> Vec<String> {
        let visible = |w: &&Window| all_workspaces || w.workspace == workspace;
        let shown = |app: &str| {
            self.is_pinned(app) || self.mru.iter().filter(visible).any(|w| w.app_id == app)
        };
        let mut out: Vec<String> = Vec::new();
        // Running apps by when their first window opened: window ids are never reused and grow,
        // so the strip does not reshuffle as focus moves.
        let mut running: Vec<&Window> = self.mru.iter().filter(visible).collect();
        running.sort_by_key(|w| w.id);
        let candidates = self
            .order
            .iter()
            .map(String::as_str)
            .chain(self.pinned.iter().map(String::as_str))
            .chain(running.iter().map(|w| w.app_id.as_str()));
        for app in candidates {
            if shown(app) && !out.iter().any(|o| o == app) {
                out.push(app.to_string());
            }
        }
        out
    }

    /// WLIST-008: move `app_id`'s button to `index` in the strip as it shows now.
    pub fn move_to(
        &mut self,
        app_id: &str,
        index: usize,
        workspace: WorkspaceId,
        all_workspaces: bool,
    ) {
        let mut strip = self.strip(workspace, all_workspaces);
        let Some(from) = strip.iter().position(|a| a == app_id) else {
            return;
        };
        let app = strip.remove(from);
        strip.insert(index.min(strip.len()), app);
        // Apps not showing now keep their place after the strip.
        let rest: Vec<String> = self
            .order
            .iter()
            .filter(|a| !strip.contains(a))
            .cloned()
            .collect();
        strip.extend(rest);
        self.order = strip;
    }

    /// WLIST-002/008/009: the strip's groups, in the user's order, then pinned apps, then running
    /// apps in the order their first window opened.
    pub fn groups(&self, workspace: WorkspaceId, all_workspaces: bool) -> Vec<Group<'_>> {
        let visible = |w: &&Window| all_workspaces || w.workspace == workspace;
        self.strip(workspace, all_workspaces)
            .into_iter()
            .filter_map(|app| {
                // The strip's names are its own copies; the group borrows the list's.
                let app_id = self
                    .pinned
                    .iter()
                    .map(String::as_str)
                    .chain(self.mru.iter().map(|w| w.app_id.as_str()))
                    .find(|a| *a == app)?;
                let windows: Vec<&Window> = self
                    .mru
                    .iter()
                    .filter(visible)
                    .filter(|w| w.app_id == app)
                    .collect();
                Some(Group {
                    app_id,
                    urgent: windows.iter().any(|w| w.urgent),
                    pinned: self.is_pinned(app_id),
                    windows,
                })
            })
            .collect()
    }

    /// WLIST-003 click policy for a group.
    pub fn click(&self, group: &Group<'_>) -> ClickAction {
        match group.windows.as_slice() {
            [] => ClickAction::Launch(group.app_id.to_string()),
            [only] if self.focused == Some(only.id) && !only.minimized => {
                ClickAction::Minimize(only.id)
            }
            [only] => ClickAction::Focus(only.id),
            many => {
                let focused_here = many.iter().any(|w| Some(w.id) == self.focused);
                if focused_here {
                    ClickAction::ShowPicker(many.iter().map(|w| w.id).collect())
                } else {
                    ClickAction::Focus(many[0].id)
                }
            }
        }
    }

    /// WLIST-004: a middle click starts a new instance.
    pub fn middle_click(&self, group: &Group<'_>) -> ClickAction {
        ClickAction::Launch(group.app_id.to_string())
    }

    /// WLIST-005: the group's right-click menu. `launchable` says whether the app has a command
    /// to start it; without one there is no "new window" and no pinning.
    pub fn menu(&self, group: &Group<'_>, launchable: bool) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = group
            .windows
            .iter()
            .map(|w| MenuItem::Window {
                id: w.id,
                title: w.title.clone(),
            })
            .collect();
        if launchable {
            items.push(MenuItem::NewWindow);
        }
        // A pinned button with no window starts the app, so only an app that can start is pinned.
        if group.pinned {
            items.push(MenuItem::Unpin);
        } else if launchable {
            items.push(MenuItem::Pin);
        }
        if group.running() {
            items.push(MenuItem::CloseAll(
                group.windows.iter().map(|w| w.id).collect(),
            ));
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WS0: WorkspaceId = WorkspaceId(0);

    fn win(id: u64, app: &str, ws: u16) -> Window {
        Window {
            id: WindowId(id),
            app_id: app.into(),
            title: format!("{app} {id}"),
            workspace: WorkspaceId(ws),
            minimized: false,
            urgent: false,
        }
    }

    #[test]
    fn wlist_003_a_single_window_toggles() {
        let mut wl = WindowList::default();
        wl.add(win(1, "editor", 0));
        wl.focus(WindowId(1));
        let g = &wl.groups(WS0, false)[0];
        assert_eq!(wl.click(g), ClickAction::Minimize(WindowId(1)));

        let mut wl = WindowList::default();
        wl.add(win(1, "editor", 0));
        let g = &wl.groups(WS0, false)[0];
        assert_eq!(wl.click(g), ClickAction::Focus(WindowId(1)));
    }

    #[test]
    fn wlist_003_b_multiple_windows_picker_in_mru() {
        let mut wl = WindowList::default();
        for i in 1..=3 {
            wl.add(win(i, "term", 0));
        }
        wl.focus(WindowId(2));
        let g = &wl.groups(WS0, false)[0];
        assert_eq!(
            wl.click(g),
            ClickAction::ShowPicker(vec![WindowId(2), WindowId(3), WindowId(1)])
        );
    }

    #[test]
    fn unfocused_group_focuses_most_recent() {
        let mut wl = WindowList::default();
        wl.add(win(1, "term", 0));
        wl.add(win(2, "term", 0));
        wl.add(win(3, "editor", 0));
        wl.focus(WindowId(3));
        let groups = wl.groups(WS0, false);
        let term = groups.iter().find(|g| g.app_id == "term").unwrap();
        assert_eq!(wl.click(term), ClickAction::Focus(WindowId(2)));
    }

    #[test]
    fn wlist_002_pinned_first_and_launch_when_empty() {
        let mut wl = WindowList::default();
        wl.set_pinned(vec!["files".into()]);
        wl.add(win(1, "term", 0));
        let groups = wl.groups(WS0, false);
        assert_eq!(groups[0].app_id, "files");
        assert!(groups[0].pinned);
        assert_eq!(wl.click(&groups[0]), ClickAction::Launch("files".into()));
    }

    #[test]
    fn wlist_009_workspace_filter() {
        let mut wl = WindowList::default();
        wl.add(win(1, "term", 0));
        wl.add(win(2, "editor", 1));
        assert_eq!(wl.groups(WS0, false).len(), 1);
        assert_eq!(wl.groups(WS0, true).len(), 2);
    }

    #[test]
    fn urgent_cleared_on_focus() {
        let mut wl = WindowList::default();
        let mut w = win(1, "chat", 0);
        w.urgent = true;
        wl.add(w);
        assert!(wl.groups(WS0, false)[0].urgent);
        wl.focus(WindowId(1));
        assert!(!wl.groups(WS0, false)[0].urgent);
    }

    fn strip(wl: &WindowList) -> Vec<&str> {
        wl.groups(WS0, false).iter().map(|g| g.app_id).collect()
    }

    #[test]
    fn wlist_002_pinned_app_shows_running() {
        let mut wl = WindowList::default();
        wl.set_pinned(vec!["files".into()]);
        assert!(!wl.groups(WS0, false)[0].running());
        wl.add(win(1, "files", 0));
        let g = &wl.groups(WS0, false)[0];
        assert!(g.running() && g.pinned);
        assert_eq!(wl.groups(WS0, false).len(), 1, "one button, not two");
    }

    #[test]
    fn wlist_004_middle_click_launches() {
        let mut wl = WindowList::default();
        wl.add(win(1, "term", 0));
        wl.focus(WindowId(1));
        let g = &wl.groups(WS0, false)[0];
        assert_eq!(wl.middle_click(g), ClickAction::Launch("term".into()));
    }

    #[test]
    fn wlist_005_menu() {
        let mut wl = WindowList::default();
        wl.add(win(1, "term", 0));
        wl.add(win(2, "term", 0));
        let g = &wl.groups(WS0, false)[0];
        assert_eq!(
            wl.menu(g, true),
            [
                MenuItem::Window {
                    id: WindowId(2),
                    title: "term 2".into()
                },
                MenuItem::Window {
                    id: WindowId(1),
                    title: "term 1".into()
                },
                MenuItem::NewWindow,
                MenuItem::Pin,
                MenuItem::CloseAll(vec![WindowId(2), WindowId(1)]),
            ]
        );
        wl.pin("term");
        let g = &wl.groups(WS0, false)[0];
        assert!(wl.menu(g, false).contains(&MenuItem::Unpin));
        assert!(!wl.menu(g, false).contains(&MenuItem::NewWindow));
        wl.unpin("term");
        let g = &wl.groups(WS0, false)[0];
        assert!(
            !wl.menu(g, false).contains(&MenuItem::Pin),
            "nothing to start it with"
        );
        // A pinned app with nothing open: no windows and nothing to close.
        let mut wl = WindowList::default();
        wl.pin("files");
        let g = &wl.groups(WS0, false)[0];
        assert_eq!(wl.menu(g, true), [MenuItem::NewWindow, MenuItem::Unpin]);
    }

    #[test]
    fn pin_and_unpin() {
        let mut wl = WindowList::default();
        wl.pin("files");
        wl.pin("files");
        assert_eq!(wl.pinned(), ["files"]);
        wl.unpin("files");
        assert!(wl.groups(WS0, false).is_empty());
    }

    #[test]
    fn wlist_008_reorder_and_keep_order() {
        let mut wl = WindowList::default();
        wl.set_pinned(vec!["files".into()]);
        wl.add(win(1, "term", 0));
        wl.add(win(2, "editor", 0));
        assert_eq!(strip(&wl), ["files", "term", "editor"]);
        wl.move_to("editor", 0, WS0, false);
        assert_eq!(strip(&wl), ["editor", "files", "term"]);
        wl.move_to("editor", 99, WS0, false);
        assert_eq!(strip(&wl), ["files", "term", "editor"]);
        wl.move_to("files", 1, WS0, false);
        let kept = wl.order();
        assert_eq!(kept, ["term", "files", "editor"]);

        // A new list with the kept order and pins shows the same strip once the apps run.
        let mut again = WindowList::default();
        again.set_pinned(vec!["files".into()]);
        again.set_order(kept);
        again.add(win(7, "editor", 0));
        again.add(win(8, "term", 0));
        assert_eq!(strip(&again), ["term", "files", "editor"]);
    }

    #[test]
    fn focus_does_not_reorder_the_strip() {
        let mut wl = WindowList::default();
        wl.add(win(1, "term", 0));
        wl.add(win(2, "editor", 0));
        wl.focus(WindowId(1));
        assert_eq!(strip(&wl), ["term", "editor"]);
        wl.focus(WindowId(2));
        assert_eq!(strip(&wl), ["term", "editor"]);
    }

    #[test]
    fn sync_follows_the_compositor() {
        let mut wl = WindowList::default();
        wl.sync(
            vec![win(1, "term", 0), win(2, "editor", 0)],
            Some(WindowId(1)),
        );
        assert_eq!(wl.focused(), Some(WindowId(1)));
        let mut renamed = win(2, "editor", 0);
        renamed.title = "draft.md".into();
        renamed.urgent = true;
        wl.sync(vec![renamed], None);
        let groups = wl.groups(WS0, false);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].windows[0].title, "draft.md");
        assert!(groups[0].urgent);
        assert_eq!(wl.focused(), None);
        wl.sync(vec![win(2, "editor", 0)], Some(WindowId(2)));
        assert!(!wl.groups(WS0, false)[0].urgent);
    }
}
