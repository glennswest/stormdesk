//! The application menu's view (MENU-001, MENU-002, MENU-004, MENU-007): [`AppMenu`] showing what
//! the model's [`MenuIndex`](stormdesk_model::menu::MenuIndex) says.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::Datelike as _;
use slint::{ComponentHandle, ModelRc, PlatformError, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::calendar::{self, Date};
use stormdesk_model::menu::{Category, Hover};
use stormdesk_proto::ipc::After;

use crate::panel::{MenuKind, MenuRequest, Shared};
use crate::ui::{AppEntry, AppMenu, CalendarDay, CalendarMenu, GroupMenu, Product, Tokens};

/// What the first of the categories is called: it shows every app.
const ALL_APPS: &str = "All apps";
/// And its icon.
const ALL_APPS_ICON: &str = "applications-all";

/// How often a category the pointer rests on is looked at.
const LOOK: Duration = Duration::from_millis(25);

/// A menu that is open: one of a button's, the application menu, or the calendar.
pub enum MenuView {
    Entries(GroupMenu),
    Apps(AppMenu),
    Calendar(CalendarMenu),
}

impl std::fmt::Debug for MenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Entries(_) => "Entries",
            Self::Apps(_) => "Apps",
            Self::Calendar(_) => "Calendar",
        })
    }
}

impl MenuView {
    /// The menu `req` asks for. As an `overlay` it covers its output and sits by the panel's `edge`.
    /// `done` is called when it is to close.
    pub fn new(
        shared: &Rc<Shared>,
        req: &MenuRequest,
        dark: bool,
        overlay: Option<&str>,
        done: impl Fn() + Clone + 'static,
    ) -> Result<Self, PlatformError> {
        match req.kind {
            MenuKind::Entries => {}
            MenuKind::Apps => {
                return app_menu(shared, req, dark, overlay, done).map(Self::Apps);
            }
            MenuKind::Calendar => {
                return calendar_menu(shared, dark, overlay, done).map(Self::Calendar);
            }
        }
        let menu = GroupMenu::new()?;
        menu.set_dark(dark);
        shared.dress(&menu.global::<Tokens>());
        menu.set_overlay(overlay.is_some());
        if let Some(edge) = overlay {
            menu.set_edge(edge.into());
        }
        menu.set_entries(crate::panel::entries_model(&req.entries));
        let (s, d) = (shared.clone(), done.clone());
        menu.on_chosen(move |i| {
            d();
            s.choose(usize::try_from(i).unwrap_or(usize::MAX));
        });
        let s = shared.clone();
        menu.on_dismissed(move || {
            done();
            s.dismiss();
        });
        Ok(Self::Entries(menu))
    }

    pub fn window(&self) -> &slint::Window {
        match self {
            Self::Entries(m) => m.window(),
            Self::Apps(m) => m.window(),
            Self::Calendar(m) => m.window(),
        }
    }

    pub fn show(&self) -> Result<(), PlatformError> {
        match self {
            Self::Entries(m) => m.show(),
            Self::Apps(m) => m.show(),
            Self::Calendar(m) => m.show(),
        }
    }

    pub fn hide(&self) -> Result<(), PlatformError> {
        match self {
            Self::Entries(m) => m.hide(),
            Self::Apps(m) => m.hide(),
            Self::Calendar(m) => m.hide(),
        }
    }

    /// The button it is for, in the menu's own coordinates.
    pub fn set_anchor(&self, (x, y, w, h): (f32, f32, f32, f32)) {
        match self {
            Self::Entries(m) => {
                m.set_anchor_x(x);
                m.set_anchor_y(y);
                m.set_anchor_w(w);
                m.set_anchor_h(h);
            }
            Self::Apps(m) => {
                m.set_anchor_x(x);
                m.set_anchor_y(y);
                m.set_anchor_w(w);
                m.set_anchor_h(h);
            }
            Self::Calendar(m) => {
                m.set_anchor_x(x);
                m.set_anchor_y(y);
                m.set_anchor_w(w);
                m.set_anchor_h(h);
            }
        }
    }
}

/// The calendar (PANEL-003), on this month.
fn calendar_menu(
    shared: &Rc<Shared>,
    dark: bool,
    overlay: Option<&str>,
    done: impl Fn() + Clone + 'static,
) -> Result<CalendarMenu, PlatformError> {
    let menu = CalendarMenu::new()?;
    menu.set_dark(dark);
    shared.dress(&menu.global::<Tokens>());
    menu.set_overlay(overlay.is_some());
    if let Some(edge) = overlay {
        menu.set_edge(edge.into());
    }
    let now = chrono::Local::now();
    let today = Date {
        year: now.year(),
        month: now.month(),
        day: now.day(),
    };
    menu.set_today(today.long().into());
    let from_sunday = shared.week_from_sunday();
    let names = (0..7).map(|i| {
        let name = calendar::WEEKDAYS[(i + if from_sunday { 6 } else { 0 }) % 7];
        SharedString::from(&name[..2])
    });
    menu.set_weekdays(ModelRc::new(VecModel::from_iter(names)));
    let show = move |menu: &CalendarMenu, (year, month): (i32, u32)| {
        let name = calendar::MONTHS[(month as usize - 1) % 12];
        menu.set_month(format!("{name} {year}").into());
        let days = calendar::weeks(year, month, from_sunday);
        let days = days.into_iter().map(|d| CalendarDay {
            day: d.day.to_string().into(),
            of_month: d.month == month,
            today: d == today,
        });
        menu.set_days(ModelRc::new(VecModel::from_iter(days)));
    };
    let shown = Cell::new((today.year, today.month));
    show(&menu, shown.get());
    let weak = menu.as_weak();
    menu.on_turned(move |by| {
        let (year, month) = shown.get();
        shown.set(if by == 0 {
            (today.year, today.month)
        } else {
            calendar::month_after(year, month, by)
        });
        if let Some(menu) = weak.upgrade() {
            show(&menu, shown.get());
        }
    });
    let (s, d) = (shared.clone(), done.clone());
    menu.on_settings(move || {
        d();
        s.time_settings();
    });
    let s = shared.clone();
    menu.on_dismissed(move || {
        done();
        s.dismiss();
    });
    Ok(menu)
}

fn model(shared: &Shared, apps: Vec<(String, String)>) -> ModelRc<AppEntry> {
    let entry = |(id, label): (String, String)| AppEntry {
        icon: shared.menu_icon(&id),
        id: id.into(),
        label: label.into(),
    };
    ModelRc::from(Rc::new(VecModel::from_iter(apps.into_iter().map(entry))))
}

/// What the open menu shows, and the pointer on its way over the categories.
struct Open {
    shared: Rc<Shared>,
    menu: slint::Weak<AppMenu>,
    /// The categories after [`ALL_APPS`].
    categories: Vec<Category>,
    shown: Cell<usize>,
    hover: RefCell<Hover>,
    since: Instant,
    look: Timer,
}

impl Open {
    fn now(&self) -> u64 {
        u64::try_from(self.since.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Show the apps of category `index`, and no search.
    fn show(&self, index: usize) {
        let Some(menu) = self.menu.upgrade() else {
            return;
        };
        self.shown.set(index);
        let category = index
            .checked_sub(1)
            .and_then(|i| self.categories.get(i))
            .copied();
        menu.set_query(SharedString::default());
        menu.set_category(i32::try_from(index).unwrap_or(0));
        menu.set_apps(model(&self.shared, self.shared.menu_apps(category)));
        menu.invoke_show_top();
    }

    fn search(&self, text: &str) {
        if text.trim().is_empty() {
            self.show(self.shown.get());
        } else if let Some(menu) = self.menu.upgrade() {
            menu.set_apps(model(&self.shared, self.shared.menu_search(text)));
            menu.invoke_show_top();
        }
    }

    /// The pointer is over a category (MENU-004).
    fn hovered(self: &Rc<Self>, index: usize, at: (f32, f32), edge: (f32, f32)) {
        let searching = self
            .menu
            .upgrade()
            .is_none_or(|m| !m.get_query().is_empty());
        if searching {
            return;
        }
        let edge = ((edge.0, 0.0), (edge.0, edge.1));
        self.hover
            .borrow_mut()
            .moved(index, self.shown.get(), at, edge, self.now());
        if !self.hover.borrow().is_waiting() || self.look.running() {
            return;
        }
        let open = Rc::downgrade(self);
        self.look.start(TimerMode::Repeated, LOOK, move || {
            let Some(open) = open.upgrade() else {
                return;
            };
            let settled = open.hover.borrow_mut().settled(open.now());
            if let Some(index) = settled {
                open.show(index);
            }
            if !open.hover.borrow().is_waiting() {
                open.look.stop();
            }
        });
    }
}

fn app_menu(
    shared: &Rc<Shared>,
    req: &MenuRequest,
    dark: bool,
    overlay: Option<&str>,
    done: impl Fn() + Clone + 'static,
) -> Result<AppMenu, PlatformError> {
    let menu = AppMenu::new()?;
    stormdesk_platform::show_os!(&menu, Product);
    menu.set_dark(dark);
    shared.dress(&menu.global::<Tokens>());
    menu.set_overlay(overlay.is_some());
    if let Some(edge) = overlay {
        menu.set_edge(edge.into());
    }
    menu.set_can_log_out(shared.can_log_out());
    menu.set_favourites(model(shared, shared.menu_favourites()));
    let categories = shared.menu_categories();
    let rows = std::iter::once((ALL_APPS, ALL_APPS_ICON))
        .chain(categories.iter().map(|c| (c.label(), c.icon())))
        .map(|(label, icon)| AppEntry {
            id: SharedString::default(),
            icon: shared.icon(icon),
            label: label.into(),
        });
    menu.set_categories(ModelRc::from(Rc::new(VecModel::from_iter(rows))));
    menu.set_can_end_machine(shared.can_end_machine());
    menu.set_log_out_icon(shared.icon("system-log-out"));
    menu.set_shut_down_icon(shared.icon("system-shutdown"));
    let open = Rc::new(Open {
        shared: shared.clone(),
        menu: menu.as_weak(),
        categories,
        shown: Cell::new(0),
        hover: RefCell::default(),
        since: Instant::now(),
        look: Timer::default(),
    });
    open.show(0);

    let index = |i: i32| usize::try_from(i).unwrap_or(0);
    let o = open.clone();
    menu.on_searched(move |text| o.search(&text));
    let o = open.clone();
    menu.on_category_chosen(move |i| o.show(index(i)));
    let o = open.clone();
    menu.on_category_hovered(move |i, x, y, edge, length| {
        o.hovered(index(i), (x, y), (edge, length));
    });
    let o = open;
    menu.on_category_left(move || o.hover.borrow_mut().left());

    let (s, d) = (shared.clone(), done.clone());
    menu.on_launched(move |id| {
        d();
        s.menu_launch(&id);
    });
    let (s, d, weak) = (shared.clone(), done.clone(), menu.as_weak());
    let (panel, anchor) = (req.panel, req.anchor);
    menu.on_app_menu(move |id, x, y| {
        // From the menu's coordinates to the panel's, which places are given in.
        let origin = weak.upgrade().map_or((0.0, 0.0), |m| {
            (m.get_anchor_x() - anchor.0, m.get_anchor_y() - anchor.1)
        });
        d();
        s.menu_app_menu(panel, &id, (x - origin.0, y - origin.1, 0.0, 0.0));
    });
    let (s, d) = (shared.clone(), done.clone());
    menu.on_about(move || {
        d();
        s.about();
    });
    let leave = |after| {
        let (s, d) = (shared.clone(), done.clone());
        move || {
            d();
            s.leave(after);
        }
    };
    menu.on_log_out(leave(After::LogIn));
    menu.on_restart(leave(After::Restart));
    menu.on_shut_down(leave(After::ShutDown));
    let s = shared.clone();
    menu.on_dismissed(move || {
        done();
        s.dismiss();
    });
    Ok(menu)
}
