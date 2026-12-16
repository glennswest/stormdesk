//! stormdesk shell. Thin Slint view over `stormdesk-model` (ADR-0002).
//!
//! Status: panel window with clock and window list rendered from the model. Window data comes from
//! `--demo` until foreign-toplevel integration lands (E2); layer-shell placement is the E0 spike.

slint::include_modules!();

use std::rc::Rc;
use std::time::Duration;

use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::windows::{ClickAction, Window, WindowList};
use stormdesk_proto::ipc::{WindowId, WorkspaceId};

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

fn label_for(app_id: &str) -> String {
    // E2: resolve through desktop entries (WLIST-010). Until then, last reverse-DNS segment.
    app_id.rsplit('.').next().unwrap_or(app_id).to_string()
}

fn to_items(wl: &WindowList, focused: Option<WindowId>) -> Vec<GroupItem> {
    wl.groups(WorkspaceId(0), false)
        .iter()
        .map(|g| GroupItem {
            app_id: g.app_id.into(),
            label: label_for(g.app_id).into(),
            count: g.windows.len() as i32,
            focused: g.windows.iter().any(|w| Some(w.id) == focused),
            urgent: g.urgent,
            pinned: g.pinned,
        })
        .collect()
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let demo = std::env::args().any(|a| a == "--demo");
    let dark = std::env::args().any(|a| a == "--dark");

    let panel = Panel::new()?;
    panel.set_dark(dark);
    panel.set_clock(clock_text());

    let list = Rc::new(std::cell::RefCell::new(if demo {
        demo_list()
    } else {
        WindowList::default()
    }));
    let focused = Rc::new(std::cell::Cell::new(demo.then_some(WindowId(3))));
    let items = Rc::new(VecModel::from(to_items(&list.borrow(), focused.get())));
    panel.set_groups(ModelRc::from(items.clone()));

    {
        let list = list.clone();
        let focused = focused.clone();
        let items = items.clone();
        panel.on_group_clicked(move |app_id| {
            let action = {
                let wl = list.borrow();
                let groups = wl.groups(WorkspaceId(0), false);
                groups.iter().find(|g| g.app_id == app_id.as_str()).map(|g| wl.click(g))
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
    }
    panel.on_menu_clicked(|| tracing::info!("menu requested (E4)"));
    panel.on_clock_clicked(|| tracing::info!("calendar requested (PANEL-003)"));
    panel.on_group_middle_clicked(|app| tracing::info!(%app, "launch new instance (WLIST-004)"));

    // PANEL-003: tick every second; the text changes on the minute boundary.
    let weak = panel.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(p) = weak.upgrade() {
            p.set_clock(clock_text());
        }
    });

    panel.run()?;
    Ok(())
}
