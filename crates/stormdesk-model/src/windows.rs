//! Window list model: grouping by app (WLIST-001), click policy (WLIST-003), workspace filter (WLIST-009).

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

#[derive(Debug, Clone, PartialEq)]
pub struct Group<'a> {
    pub app_id: &'a str,
    /// Windows in most-recently-used order.
    pub windows: Vec<&'a Window>,
    pub pinned: bool,
    pub urgent: bool,
}

#[derive(Debug, Default)]
pub struct WindowList {
    /// All windows, most-recently-used first.
    mru: Vec<Window>,
    focused: Option<WindowId>,
    pinned: Vec<String>,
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

    pub fn set_pinned(&mut self, pinned: Vec<String>) {
        self.pinned = pinned;
    }

    /// WLIST-002/009: pinned apps first in pin order, then running apps by first appearance.
    pub fn groups(&self, workspace: WorkspaceId, all_workspaces: bool) -> Vec<Group<'_>> {
        let visible = |w: &&Window| all_workspaces || w.workspace == workspace;
        let mut order: Vec<&str> = self.pinned.iter().map(String::as_str).collect();
        for w in self.mru.iter().rev().filter(visible) {
            if !order.contains(&w.app_id.as_str()) {
                order.push(&w.app_id);
            }
        }
        order
            .into_iter()
            .map(|app| {
                let windows: Vec<&Window> = self
                    .mru
                    .iter()
                    .filter(visible)
                    .filter(|w| w.app_id == app)
                    .collect();
                Group {
                    app_id: app,
                    urgent: windows.iter().any(|w| w.urgent),
                    pinned: self.pinned.iter().any(|p| p == app),
                    windows,
                }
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
}
