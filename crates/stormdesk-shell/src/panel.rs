//! The panel (PANEL-001..003) and its window list (WLIST), wired to `stormdesk-model`.
//!
//! Independent of how the panel reaches the screen: a layer-shell surface (`crate::layer`) or a
//! regular window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, PlatformError, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::windows::{ClickAction, Window, WindowList};
use stormdesk_proto::ipc::{WindowId, WorkspaceId};

use crate::ui::{GroupItem, Panel};

/// How the panel starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PanelOptions {
    /// Show sample windows in the window list. Real windows arrive with foreign-toplevel (#14).
    pub demo: bool,
    /// Dark theme.
    pub dark: bool,
}

/// A running panel: the Slint component and the timer that keeps its clock current.
pub struct PanelHandle {
    panel: Panel,
    _clock: Timer,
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
    wl.focus(WindowId(3));
    wl
}

/// The label a group shows. Desktop-entry names replace this with WLIST-010 (#20).
fn label_for(app_id: &str) -> String {
    app_id.rsplit('.').next().unwrap_or(app_id).to_string()
}

fn to_items(wl: &WindowList, focused: Option<WindowId>) -> Vec<GroupItem> {
    wl.groups(WorkspaceId(0), false)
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
    panel.set_dark(opts.dark);
    panel.set_clock(clock_text());

    let list = Rc::new(RefCell::new(if opts.demo {
        demo_list()
    } else {
        WindowList::default()
    }));
    let focused = Rc::new(Cell::new(opts.demo.then_some(WindowId(3))));
    let items = Rc::new(VecModel::from(to_items(&list.borrow(), focused.get())));
    panel.set_groups(ModelRc::from(items.clone()));

    panel.on_group_clicked(move |app_id| {
        let action = {
            let wl = list.borrow();
            let groups = wl.groups(WorkspaceId(0), false);
            groups
                .iter()
                .find(|g| g.app_id == app_id.as_str())
                .map(|g| wl.click(g))
        };
        tracing::info!(?action, "window list click");
        match action {
            Some(ClickAction::Focus(id)) => {
                list.borrow_mut().focus(id);
                focused.set(Some(id));
            }
            Some(ClickAction::Minimize(_)) => focused.set(None),
            _ => {}
        }
        items.set_vec(to_items(&list.borrow(), focused.get()));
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

    Ok(PanelHandle {
        panel,
        _clock: clock,
    })
}
