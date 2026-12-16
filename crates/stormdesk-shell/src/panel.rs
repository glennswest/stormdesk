//! The panel (PANEL-001..003) and its window list (WLIST), wired to `stormdesk-model`.
//!
//! Independent of how the panel reaches the screen: a layer-shell surface (`crate::layer`) or a
//! regular window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, PlatformError, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::windows::{ClickAction, Window, WindowList};
use stormdesk_proto::ipc::{WindowId, WorkspaceId};

use crate::settings::ShellSettings;
use crate::ui::{GroupItem, Panel};

/// How the panel starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PanelOptions {
    /// Show sample windows in the window list. Real windows arrive with foreign-toplevel (#14).
    pub demo: bool,
    /// The settings to start with; settingsd's values replace them as they arrive.
    pub settings: ShellSettings,
}

/// The window list's state, shared with the panel's callbacks.
struct WindowListState {
    list: RefCell<WindowList>,
    focused: Cell<Option<WindowId>>,
    all_workspaces: Cell<bool>,
    items: Rc<VecModel<GroupItem>>,
}

impl WindowListState {
    fn refresh(&self) {
        self.items.set_vec(to_items(
            &self.list.borrow(),
            self.focused.get(),
            self.all_workspaces.get(),
        ));
    }
}

/// A running panel: the Slint component, its window list and the timer that keeps its clock
/// current.
pub struct PanelHandle {
    panel: Panel,
    windows: Rc<WindowListState>,
    _clock: Timer,
    settings: Option<Timer>,
}

impl std::fmt::Debug for PanelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanelHandle").finish_non_exhaustive()
    }
}

impl PanelHandle {
    /// The Slint window the panel draws into.
    pub fn window(&self) -> &slint::Window {
        self.panel.window()
    }

    /// Show the panel and run Slint's own event loop (the regular-window path).
    pub fn run(&self) -> Result<(), PlatformError> {
        self.panel.run()
    }

    /// Show the panel without running an event loop (the layer-shell path drives its own).
    pub fn show(&self) -> Result<(), PlatformError> {
        self.panel.show()
    }

    /// Apply settings (#56): theme, height, which windows the list shows, and a vertical layout
    /// for a left or right edge (PANEL-006). Where the surface sits is the layer surface's
    /// business (`crate::layer`).
    pub fn apply(&self, settings: &ShellSettings) {
        apply(&self.panel, &self.windows, settings);
    }

    /// Apply the settings that arrive on `rx` while Slint's own event loop runs the panel (the
    /// regular-window path; the layer-shell path has its own loop).
    pub fn follow_settings(&mut self, rx: Receiver<ShellSettings>) {
        let panel = self.panel.clone_strong();
        let windows = self.windows.clone();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, SETTINGS_POLL, move || {
            while let Ok(s) = rx.try_recv() {
                apply(&panel, &windows, &s);
            }
        });
        self.settings = Some(timer);
    }
}

/// How often the regular-window panel looks for new settings.
const SETTINGS_POLL: Duration = Duration::from_millis(200);

fn apply(panel: &Panel, windows: &WindowListState, settings: &ShellSettings) {
    panel.set_dark(settings.dark);
    panel.set_panel_height(settings.panel_height as f32);
    panel.set_vertical(settings.edge.is_vertical());
    if windows.all_workspaces.replace(settings.all_workspaces) != settings.all_workspaces {
        windows.refresh();
    }
}

fn clock_text() -> SharedString {
    chrono::Local::now().format("%H:%M").to_string().into()
}

fn demo_list() -> WindowList {
    let mut wl = WindowList::default();
    wl.set_pinned(vec!["org.stormdesk.Files".into()]);
    for (id, app, title) in [
        (1, "org.stormdesk.Terminal", "Terminal"),
        (2, "org.stormdesk.Terminal", "Terminal — build"),
        (3, "org.stormdesk.Editor", "notes.md"),
    ] {
        wl.add(Window {
            id: WindowId(id),
            app_id: app.into(),
            title: title.into(),
            workspace: WorkspaceId(0),
            minimized: false,
            urgent: false,
        });
    }
    // On another workspace: shown only with window-list.all-workspaces.
    wl.add(Window {
        id: WindowId(4),
        app_id: "org.stormdesk.Music".into(),
        title: "Playlist".into(),
        workspace: WorkspaceId(1),
        minimized: false,
        urgent: false,
    });
    wl.focus(WindowId(3));
    wl
}

/// The label a group shows. Desktop-entry names replace this with WLIST-010 (#20).
fn label_for(app_id: &str) -> String {
    app_id.rsplit('.').next().unwrap_or(app_id).to_string()
}

fn to_items(wl: &WindowList, focused: Option<WindowId>, all_workspaces: bool) -> Vec<GroupItem> {
    wl.groups(WorkspaceId(0), all_workspaces)
        .iter()
        .map(|g| GroupItem {
            app_id: g.app_id.into(),
            label: label_for(g.app_id).into(),
            count: i32::try_from(g.windows.len()).unwrap_or(i32::MAX),
            focused: g.windows.iter().any(|w| Some(w.id) == focused),
            urgent: g.urgent,
            pinned: g.pinned,
        })
        .collect()
}

/// Create the panel on the current thread's Slint platform.
pub fn build(opts: PanelOptions) -> Result<PanelHandle, PlatformError> {
    let panel = Panel::new()?;
    panel.set_clock(clock_text());

    let windows = Rc::new(WindowListState {
        list: RefCell::new(if opts.demo {
            demo_list()
        } else {
            WindowList::default()
        }),
        focused: Cell::new(opts.demo.then_some(WindowId(3))),
        all_workspaces: Cell::new(opts.settings.all_workspaces),
        items: Rc::new(VecModel::default()),
    });
    windows.refresh();
    panel.set_groups(ModelRc::from(windows.items.clone()));

    let state = windows.clone();
    panel.on_group_clicked(move |app_id| {
        let action = {
            let wl = state.list.borrow();
            let groups = wl.groups(WorkspaceId(0), state.all_workspaces.get());
            groups
                .iter()
                .find(|g| g.app_id == app_id.as_str())
                .map(|g| wl.click(g))
        };
        tracing::info!(?action, "window list click");
        match action {
            Some(ClickAction::Focus(id)) => {
                state.list.borrow_mut().focus(id);
                state.focused.set(Some(id));
            }
            Some(ClickAction::Minimize(_)) => state.focused.set(None),
            _ => {}
        }
        state.refresh();
    });
    panel.on_menu_clicked(|| tracing::info!("menu button activated"));
    panel.on_clock_clicked(|| tracing::info!("clock activated"));
    panel.on_group_middle_clicked(|app| tracing::info!(%app, "group middle-clicked"));

    // PANEL-003: tick every second; the text changes on the minute boundary.
    let weak = panel.as_weak();
    let clock = Timer::default();
    clock.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(p) = weak.upgrade() {
            p.set_clock(clock_text());
        }
    });

    let handle = PanelHandle {
        panel,
        windows,
        _clock: clock,
        settings: None,
    };
    handle.apply(&opts.settings);
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(all_workspaces: bool) -> Vec<String> {
        to_items(&demo_list(), None, all_workspaces)
            .iter()
            .map(|g| g.label.to_string())
            .collect()
    }

    /// window-list.all-workspaces (#56): the window on another workspace shows only with it on.
    #[test]
    fn all_workspaces_setting_widens_the_list() {
        let (here, all) = (labels(false), labels(true));
        assert!(!here.iter().any(|l| l == "Music"), "{here:?}");
        assert!(all.iter().any(|l| l == "Music"), "{all:?}");
        assert_eq!(all.len(), here.len() + 1);
    }
}
