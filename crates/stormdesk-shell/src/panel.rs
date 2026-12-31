//! The panel (PANEL-001..003) and its window list (WLIST), wired to `stormdesk-model`.
//!
//! Independent of how the panel reaches the screen: a layer-shell surface (`crate::layer`) or a
//! regular window. Every panel of the shell (one per output, PANEL-010) shows one window list,
//! [`Shared`]: the compositor's windows as its feed gives them, with the pins and the order the
//! user chose, which persist in the window-list file (`stormdesk_proto::window_list`).
//!
//! What the buttons do:
//! - a click: WLIST-003 (focus, minimize, or a menu of the app's windows), or starts a pinned app
//!   with no window;
//! - a middle click: a new instance (WLIST-004);
//! - a right click: the app's menu (WLIST-005): its windows, a new window, pin or unpin, close
//!   all;
//! - a drag: moves the button (WLIST-008).
//!
//! Menus are shown by the panel's host ([`Shared::take_menu`]): an overlay surface on
//! layer-shell, a window of its own otherwise.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use chrono::Timelike as _;
use slint::{
    ComponentHandle, Model as _, ModelRc, PlatformError, SharedString, Timer, TimerMode, VecModel,
};
use stormdesk_model::apps::{AppIndex, GENERIC_ICON};
use stormdesk_model::calendar::{self, Regional};
use stormdesk_model::menu::{Category, MenuIndex};
use stormdesk_model::windows::{ClickAction, MenuItem, Window, WindowList};
use stormdesk_platform::ACTIVATION_TOKEN_ENV;
use stormdesk_proto::ipc::{
    After, CompositorToShell, HotCornerAction, Pointing, ShellToCompositor, ShellWindow, WindowId,
    WorkspaceId,
};
use stormdesk_proto::menu::MenuFile;
use stormdesk_proto::window_list::WindowListFile;
use stormdesk_proto::{COMPOSITOR_SOCKET_ENV, ENDS_MACHINE_ENV};
use tracing::{debug, info, warn};

use crate::icons::Icons;
use crate::ipc::Requests;
use crate::menu::MenuView;
use crate::settings::ShellSettings;
use crate::ui::{GroupItem, Panel, Tokens};

/// How the panel starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelOptions {
    /// Show sample windows in the window list, for running the shell with no compositor link.
    pub demo: bool,
    /// The settings to start with; settingsd's values replace them as they arrive.
    pub settings: ShellSettings,
}

/// What the window list is connected to.
#[derive(Debug, Default)]
pub struct Wiring {
    /// The compositor link the window list's requests go on. Without one (the shell run alone),
    /// the list acts on its own windows only.
    pub requests: Option<Requests>,
    /// The desktop entries app-ids resolve to (WLIST-010).
    pub apps: AppIndex,
    /// Them again, whenever they change (MENU-009).
    pub app_changes: Option<Receiver<AppIndex>>,
    /// The directories the apps' icons are in, most important first.
    pub icon_dirs: Vec<PathBuf>,
    /// The window-list file the pins and the order are kept in (WLIST-002, WLIST-008).
    pub file: Option<PathBuf>,
    /// The file of the menu's favourites and launch counts (MENU-002).
    pub menu_file: Option<PathBuf>,
    /// Whether the machine can be restarted and shut down from this session (SESS-005).
    pub ends_machine: bool,
}

/// Whether what started this session restarts or shuts down the machine after it (SESS-005).
pub fn ends_machine() -> bool {
    std::env::var_os(ENDS_MACHINE_ENV).is_some_and(|v| v == "1")
}

/// The window-list file in the configuration directory the environment names.
pub fn window_list_file() -> Option<PathBuf> {
    Some(stormdesk_proto::window_list::user_file(&config_home()?))
}

/// The menu's file in the configuration directory the environment names.
pub fn menu_file() -> Option<PathBuf> {
    Some(stormdesk_proto::menu::user_file(&config_home()?))
}

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// A panel and a button's place in it.
type MenuPlace = (u32, (f32, f32, f32, f32));

/// What a menu is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Entries,
    /// The application menu.
    Apps,
    /// The clock's (PANEL-003).
    Calendar,
}

/// A menu a panel asks its host to show: which panel, the button's place in it (x, y, width,
/// height, logical px) and the entries, top to bottom, where it has some.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuRequest {
    pub panel: u32,
    pub anchor: (f32, f32, f32, f32),
    pub entries: Vec<String>,
    pub kind: MenuKind,
}

/// What a menu entry does.
#[derive(Debug, Clone, PartialEq)]
enum Choice {
    Activate(WindowId),
    Launch(String),
    Pin(String),
    Unpin(String),
    /// MENU-002: make an app a favourite, or no longer.
    Favourite(String),
    Unfavourite(String),
    Close(Vec<WindowId>),
    /// SESS-004: end the session without waiting for the windows still open.
    LeaveAnyway(After),
    /// SESS-004: stay after all.
    Stay,
}

/// A program the user is starting, waiting for its activation token (COMP-005).
#[derive(Debug)]
struct Launch {
    id: u64,
    app: String,
    command: Vec<String>,
}

/// How long a program waits for its token before it starts without.
const TOKEN_WAIT: Duration = Duration::from_millis(500);

/// Whether a desktop entry's `TryExec` is there to run: a path, or a name on the `PATH`.
fn runnable(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let ok = |p: &std::path::Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return ok(program.as_ref());
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| ok(&dir.join(program))))
}

/// The page Date & Time that plugs into `stormsettings` (SET-017), as our package has it.
const TIME_PLUGIN: &str = "/usr/share/stormsettings/pages/date-time/manifest.toml";

/// What opens the date and time's page (PANEL-003): `stormsettings`, where it is there with our page, or
/// our own Settings.
fn time_command(plugged_in: bool) -> Vec<String> {
    let command: &[&str] = if plugged_in {
        &["stormsettings", "date-time"]
    } else {
        &["stormdesk-settings", "--page", "Date & Time"]
    };
    command.iter().map(|&s| s.to_owned()).collect()
}

/// The app-id of the desktop-file ID `id`.
fn app_id_of(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

/// Where stormdesk's own `program` is: beside this one, else on the `PATH`.
fn own_program(program: &str) -> String {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(program))
        .filter(|p| p.is_file())
        .map_or_else(|| program.to_owned(), |p| p.to_string_lossy().into_owned())
}

/// Start `command` for `app` on its own, without the shell's link to the compositor; `token` lets
/// its first window take focus (COMP-005).
fn spawn(app: &str, command: &[String], token: Option<&str>) {
    let Some((program, args)) = command.split_first() else {
        return;
    };
    let program = &if program.starts_with("stormdesk-") {
        own_program(program)
    } else {
        program.clone()
    };
    let mut child = Command::new(program);
    child
        .args(args)
        .env_remove(COMPOSITOR_SOCKET_ENV)
        .env_remove(ENDS_MACHINE_ENV)
        .env_remove(ACTIVATION_TOKEN_ENV)
        .stdin(Stdio::null());
    if let Some(token) = token {
        child.env(ACTIVATION_TOKEN_ENV, token);
    }
    let child = child.spawn();
    match child {
        Ok(mut child) => {
            info!(app, pid = child.id(), "launched");
            // Reap it when it exits.
            let _ = std::thread::Builder::new()
                .name("launched".into())
                .spawn(move || child.wait());
        }
        Err(e) => warn!(%e, app, program, ?args, "launching"),
    }
}

/// The window list every panel of the shell shows.
pub struct Shared {
    list: RefCell<WindowList>,
    apps: RefCell<AppIndex>,
    icons: RefCell<Icons>,
    menu: RefCell<MenuIndex>,
    /// Desktop-file IDs, in the order they were added.
    favourites: RefCell<Vec<String>>,
    all_workspaces: Cell<bool>,
    /// How the user's locale writes the time, and what the user said of it (PANEL-003).
    regional: Regional,
    twelve_hours: Cell<Option<bool>>,
    /// The colour scheme and reduced motion the compositor was told.
    dark: Cell<bool>,
    reduce_motion: Cell<bool>,
    high_contrast: Cell<bool>,
    /// The pointer's size it was told; it has its own at first.
    text_size: Cell<u16>,
    font: RefCell<String>,
    pointer_size: Cell<u16>,
    pointing: Cell<Pointing>,
    items: Rc<VecModel<GroupItem>>,
    wiring: Wiring,
    /// The menu waiting for its host, and what the entries of the open menu do.
    pending_menu: RefCell<Option<MenuRequest>>,
    choices: RefCell<Vec<Choice>>,
    /// A panel that gave the keyboard back (PANEL-009), for its host.
    released: Cell<Option<u32>>,
    /// The compositor asked for the application menu (MENU-001: Super).
    menu_wanted: Cell<bool>,
    /// Programs waiting for their activation token, oldest first, and the next one's number.
    launches: RefCell<Vec<Launch>>,
    next_launch: Cell<u64>,
    /// The panel and place of the main menu when it was last open, for the logout menu.
    menu_place: Cell<Option<MenuPlace>>,
    /// What was asked to follow the session when the user last left it (SESS-005).
    after: Cell<After>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("wiring", &self.wiring)
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The window list for `opts`, with the pins and order the window-list file holds.
    pub fn new(opts: PanelOptions, mut wiring: Wiring) -> Rc<Self> {
        let apps = std::mem::take(&mut wiring.apps);
        let icons = Icons::new(std::mem::take(&mut wiring.icon_dirs), 1.0);
        let saved = wiring
            .menu_file
            .as_deref()
            .and_then(read_menu_file)
            .unwrap_or_default();
        let menu = MenuIndex::default()
            .with_launches(saved.launches)
            .refreshed(&apps, runnable);
        let mut list = if opts.demo {
            demo_list()
        } else {
            WindowList::default()
        };
        if let Some(saved) = wiring.file.as_deref().and_then(read_file) {
            list.set_pinned(saved.pinned);
            list.set_order(saved.order);
        }
        let shared = Rc::new(Self {
            list: RefCell::new(list),
            apps: RefCell::new(apps),
            icons: RefCell::new(icons),
            menu: RefCell::new(menu),
            favourites: RefCell::new(saved.favourites),
            all_workspaces: Cell::new(opts.settings.all_workspaces),
            regional: Regional::of_environment(|v| std::env::var(v).ok()),
            twelve_hours: Cell::new(opts.settings.twelve_hours),
            dark: Cell::new(false),
            reduce_motion: Cell::new(false),
            high_contrast: Cell::new(false),
            text_size: Cell::new(100),
            font: RefCell::default(),
            pointer_size: Cell::new(ShellSettings::default().pointer_size),
            pointing: Cell::new(Pointing::default()),
            items: Rc::new(VecModel::default()),
            wiring,
            pending_menu: RefCell::new(None),
            choices: RefCell::new(Vec::new()),
            released: Cell::new(None),
            menu_wanted: Cell::new(false),
            launches: RefCell::new(Vec::new()),
            next_launch: Cell::new(0),
            menu_place: Cell::new(None),
            after: Cell::default(),
        });
        shared.refresh();
        shared
    }

    /// The buttons, as the panels show them.
    pub fn items(&self) -> Vec<GroupItem> {
        self.items.iter().collect()
    }

    /// Take the desktop entries if they changed (MENU-009).
    pub fn poll_apps(&self) {
        let newest = self
            .wiring
            .app_changes
            .as_ref()
            .and_then(|rx| rx.try_iter().last());
        if let Some(apps) = newest {
            let menu = self.menu.borrow().refreshed(&apps, runnable);
            *self.menu.borrow_mut() = menu;
            *self.apps.borrow_mut() = apps;
            let icons = self.icons.borrow().again(None);
            *self.icons.borrow_mut() = icons;
            self.refresh();
        }
    }

    /// Have the icons in the size an output of `scale` shows.
    pub fn set_icon_scale(&self, scale: f64) {
        if self.icons.borrow().fit(scale) {
            return;
        }
        let icons = self.icons.borrow().again(Some(scale));
        *self.icons.borrow_mut() = icons;
        self.refresh();
    }

    /// The picture of the app `id` in the menu.
    pub(crate) fn menu_icon(&self, id: &str) -> slint::Image {
        let menu = self.menu.borrow();
        let icon = menu.get(id).and_then(|e| e.icon.as_deref());
        self.icons.borrow().get(icon.unwrap_or(GENERIC_ICON))
    }

    /// The picture called `name` in the icon theme, for the menu's own rows.
    pub(crate) fn icon(&self, name: &str) -> slint::Image {
        self.icons.borrow().get(name)
    }

    /// The menu's categories that have apps.
    pub(crate) fn menu_categories(&self) -> Vec<Category> {
        self.menu.borrow().categories()
    }

    /// The apps of `category`, or all, as ID and name.
    pub(crate) fn menu_apps(&self, category: Option<Category>) -> Vec<(String, String)> {
        let menu = self.menu.borrow();
        let apps = category.map_or_else(|| menu.all(), |c| menu.in_category(c));
        apps.iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect()
    }

    /// MENU-005: the apps `text` finds, best first.
    pub(crate) fn menu_search(&self, text: &str) -> Vec<(String, String)> {
        let menu = self.menu.borrow();
        let found = menu.search(text);
        found
            .iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect()
    }

    /// The favourites that are installed.
    pub(crate) fn menu_favourites(&self) -> Vec<(String, String)> {
        let menu = self.menu.borrow();
        self.favourites
            .borrow()
            .iter()
            .filter_map(|id| menu.get(id))
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect()
    }

    /// Start the app `id` from the menu, and count it (MENU-005).
    pub(crate) fn menu_launch(self: &Rc<Self>, id: &str) {
        self.menu.borrow_mut().record_launch(id);
        self.save_menu();
        self.launch(app_id_of(id));
    }

    /// The menu of the app `id` in the application menu: favourite or not, on the panel or not.
    pub(crate) fn menu_app_menu(&self, panel: u32, id: &str, anchor: (f32, f32, f32, f32)) {
        let app = app_id_of(id).to_owned();
        let favourite = if self.favourites.borrow().iter().any(|f| f == id) {
            ("Remove from favourites", Choice::Unfavourite(id.into()))
        } else {
            ("Add to favourites", Choice::Favourite(id.into()))
        };
        let pin = if self.list.borrow().pinned().contains(&app) {
            ("Unpin from panel", Choice::Unpin(app))
        } else {
            ("Pin to panel", Choice::Pin(app))
        };
        let (entries, choices) = [favourite, pin]
            .into_iter()
            .map(|(label, choice)| (label.to_owned(), choice))
            .unzip();
        self.open_menu(panel, anchor, entries, choices);
    }

    /// MENU-012: show the About window.
    pub(crate) fn about(self: &Rc<Self>) {
        let command = ["stormdesk-shell", "--about"].map(str::to_owned).to_vec();
        self.start("stormdesk-shell", command);
    }

    /// SESS-004: only the compositor can end the session.
    pub(crate) fn can_log_out(&self) -> bool {
        self.wiring.requests.is_some()
    }

    /// SESS-005: whether this session can restart or shut down the machine.
    pub(crate) fn can_end_machine(&self) -> bool {
        self.wiring.ends_machine && self.can_log_out()
    }

    /// Ask the windows to close, end the session, and then what `after` says.
    pub(crate) fn leave(&self, after: After) {
        self.after.set(after);
        self.send(ShellToCompositor::LogOut {
            force: false,
            after,
        });
    }

    /// Keep the favourites and the launch counts (MENU-002).
    fn save_menu(&self) {
        let Some(path) = &self.wiring.menu_file else {
            return;
        };
        let file = MenuFile {
            favourites: self.favourites.borrow().clone(),
            launches: self
                .menu
                .borrow()
                .launches()
                .map(|(id, n)| (id.to_owned(), n))
                .collect(),
        };
        let written = file
            .to_text()
            .map_err(std::io::Error::other)
            .and_then(|text| write_file(path, &text));
        if let Err(e) = written {
            warn!(%e, path = %path.display(), "saving the menu's favourites");
        }
    }

    /// Tell the compositor the colour scheme (COMP-024), which it takes to be light at first.
    fn set_dark(&self, dark: bool) {
        if self.dark.replace(dark) != dark {
            self.send(ShellToCompositor::SetColorScheme { dark });
        }
    }

    /// Tell the compositor whether colours are in high contrast (THEME-007), which they are not at first.
    fn set_high_contrast(&self, on: bool) {
        if self.high_contrast.replace(on) != on {
            self.send(ShellToCompositor::SetHighContrast { on });
        }
    }

    /// Tell the compositor the family of text (THEME-013), which is the theme's at first.
    fn set_font(&self, family: &str) {
        if *self.font.borrow() != family {
            *self.font.borrow_mut() = family.into();
            self.send(ShellToCompositor::SetFont {
                family: family.into(),
            });
        }
    }

    /// Give a window's tokens the size (THEME-012) and family (THEME-013) of text and the contrast
    /// (THEME-007).
    pub fn dress(&self, tokens: &Tokens<'_>) {
        tokens.set_text_scale(self.text_scale());
        tokens.set_contrast(self.high_contrast.get());
        tokens.set_font(self.font.borrow().as_str().into());
    }

    /// Tell the compositor whether to reduce motion (COMP-013), which it does not at first.
    fn set_reduce_motion(&self, on: bool) {
        if self.reduce_motion.replace(on) != on {
            self.send(ShellToCompositor::SetReduceMotion { on });
        }
    }

    /// Tell the compositor how large text is (THEME-012), once it is not as large as by itself.
    fn set_text_size(&self, percent: u16) {
        if self.text_size.replace(percent) != percent {
            self.send(ShellToCompositor::SetTextSize { percent });
        }
    }

    /// How large text is in the shell's windows, 1 being the usual (THEME-012).
    fn text_scale(&self) -> f32 {
        f32::from(self.text_size.get()) / 100.0
    }

    /// Tell the compositor how large the pointer is (THEME-011), once it is not as large as by itself.
    fn set_pointer_size(&self, size: u16) {
        if self.pointer_size.replace(size) != size {
            self.send(ShellToCompositor::SetCursorSize { size });
        }
    }

    /// Tell the compositor how mice and touchpads behave (COMP-026), once it is not as by itself.
    fn set_pointing(&self, pointing: Pointing) {
        if self.pointing.replace(pointing) != pointing {
            self.send(ShellToCompositor::SetPointing(pointing));
        }
    }

    fn set_all_workspaces(&self, all: bool) {
        if self.all_workspaces.replace(all) != all {
            self.refresh();
        }
    }

    /// Take a message from the compositor: the window feed replaces the list's windows.
    pub fn apply(&self, msg: CompositorToShell) {
        match msg {
            CompositorToShell::LaunchToken { token } => {
                let first = {
                    let mut launches = self.launches.borrow_mut();
                    (!launches.is_empty()).then(|| launches.remove(0))
                };
                if let Some(l) = first {
                    spawn(&l.app, &l.command, Some(&token));
                }
            }
            CompositorToShell::LogOutBlocked { windows } => self.logout_blocked(&windows),
            CompositorToShell::HotCorner {
                action: HotCornerAction::OpenMenu,
            } => self.menu_wanted.set(true),
            CompositorToShell::Windows { windows, focused } => self.show_windows(windows, focused),
            _ => {}
        }
    }

    fn show_windows(&self, windows: Vec<ShellWindow>, focused: Option<WindowId>) {
        let windows = windows
            .into_iter()
            .map(|w| Window {
                id: w.id,
                app_id: w.app_id,
                title: w.title,
                // Workspaces arrive with #31; until then every window is on the first.
                workspace: WorkspaceId(0),
                minimized: w.minimized,
                urgent: w.urgent,
            })
            .collect();
        self.list.borrow_mut().sync(windows, focused);
        self.refresh();
    }

    fn refresh(&self) {
        self.items.set_vec(to_items(
            &self.list.borrow(),
            &self.apps.borrow(),
            &self.icons.borrow(),
            self.all_workspaces.get(),
        ));
    }

    fn send(&self, msg: ShellToCompositor) -> bool {
        match &self.wiring.requests {
            Some(r) => {
                r.send(&msg);
                true
            }
            None => false,
        }
    }

    fn activate(&self, id: WindowId) {
        if !self.send(ShellToCompositor::ActivateWindow { window: id }) {
            self.list.borrow_mut().focus(id);
            self.refresh();
        }
    }

    fn minimize(&self, id: WindowId) {
        if !self.send(ShellToCompositor::MinimizeWindow { window: id }) {
            self.list.borrow_mut().minimize(id);
            self.refresh();
        }
    }

    fn close(&self, ids: &[WindowId]) {
        for id in ids {
            if !self.send(ShellToCompositor::CloseWindow { window: *id }) {
                self.list.borrow_mut().remove(*id);
            }
        }
        self.refresh();
    }

    /// The command that starts `app_id`, from its desktop entry.
    fn command(&self, app_id: &str) -> Option<Vec<String>> {
        self.apps.borrow().resolve(app_id, "").command
    }

    /// WLIST-004: start a new instance of `app_id`.
    fn launch(self: &Rc<Self>, app_id: &str) {
        let Some(cmd) = self.command(app_id) else {
            warn!(app_id, "no desktop entry with a command for this app");
            return;
        };
        self.start(app_id, cmd);
    }

    /// Start `command`, with an activation token if the compositor gives one in time.
    fn start(self: &Rc<Self>, app: &str, command: Vec<String>) {
        if !self.send(ShellToCompositor::RequestLaunchToken) {
            spawn(app, &command, None);
            return;
        }
        let id = self.next_launch.get();
        self.next_launch.set(id + 1);
        self.launches.borrow_mut().push(Launch {
            id,
            app: app.to_owned(),
            command,
        });
        let shared = Rc::downgrade(self);
        Timer::single_shot(TOKEN_WAIT, move || {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let late = {
                let mut launches = shared.launches.borrow_mut();
                let at = launches.iter().position(|l| l.id == id);
                at.map(|i| launches.remove(i))
            };
            if let Some(l) = late {
                spawn(&l.app, &l.command, None);
            }
        });
    }

    /// SESS-004: say which windows are still open, and let the user end the session anyway.
    fn logout_blocked(&self, windows: &[WindowId]) {
        // Choosing one of them shows that window, to deal with it.
        let (mut entries, mut choices): (Vec<String>, Vec<Choice>) = self
            .list
            .borrow()
            .windows()
            .iter()
            .filter(|w| windows.contains(&w.id))
            .map(|w| {
                let name = self.title_or_name(&w.app_id, w.title.clone());
                (format!("Still open: {name}"), Choice::Activate(w.id))
            })
            .unzip();
        let after = self.after.get();
        let anyway = match after {
            After::LogIn => "Log out anyway",
            After::Restart => "Restart anyway",
            After::ShutDown => "Shut down anyway",
        };
        entries.push(anyway.into());
        choices.push(Choice::LeaveAnyway(after));
        entries.push("Stay logged in".into());
        choices.push(Choice::Stay);
        let (panel, anchor) = self.menu_place.get().unwrap_or((1, (0.0, 0.0, 0.0, 0.0)));
        self.open_menu(panel, anchor, entries, choices);
    }

    /// MENU-001: the application menu, of the panel's menu button.
    pub fn main_menu(&self, panel: u32, anchor: (f32, f32, f32, f32)) {
        self.menu_place.set(Some((panel, anchor)));
        self.dismiss();
        *self.pending_menu.borrow_mut() = Some(MenuRequest {
            panel,
            anchor,
            entries: Vec::new(),
            kind: MenuKind::Apps,
        });
    }

    /// PANEL-003: ask the host for the calendar.
    pub fn calendar(&self, panel: u32, anchor: (f32, f32, f32, f32)) {
        self.dismiss();
        *self.pending_menu.borrow_mut() = Some(MenuRequest {
            panel,
            anchor,
            entries: Vec::new(),
            kind: MenuKind::Calendar,
        });
    }

    /// Whether weeks begin on Sunday where the user is.
    pub(crate) fn week_from_sunday(&self) -> bool {
        self.regional.from_sunday
    }

    /// The panel's clock now; a vertical panel has no room for the half of the day.
    fn clock_text(&self, vertical: bool) -> SharedString {
        let now = chrono::Local::now();
        let twelve = self
            .twelve_hours
            .get()
            .unwrap_or(self.regional.twelve_hours);
        let text = calendar::time(now.hour(), now.minute(), twelve);
        let short = text.split(' ').next().filter(|_| vertical);
        short.unwrap_or(&text).into()
    }

    /// Settings, on the page of the date and time (SET-015, SET-017).
    pub(crate) fn time_settings(self: &Rc<Self>) {
        let plugged_in = runnable("stormsettings") && std::path::Path::new(TIME_PLUGIN).is_file();
        let command = time_command(plugged_in);
        self.start("settings", command);
    }

    /// Keep the pins and the order (WLIST-002, WLIST-008).
    fn save(&self) {
        let Some(path) = &self.wiring.file else {
            return;
        };
        let list = self.list.borrow();
        let file = WindowListFile {
            pinned: list.pinned().to_vec(),
            order: list.order(),
        };
        let written = file
            .to_text()
            .map_err(std::io::Error::other)
            .and_then(|text| write_file(path, &text));
        if let Err(e) = written {
            warn!(%e, path = %path.display(), "saving the window list");
        }
    }

    fn with_group<T>(
        &self,
        app_id: &str,
        f: impl FnOnce(&WindowList, &stormdesk_model::windows::Group<'_>) -> T,
    ) -> Option<T> {
        let list = self.list.borrow();
        let groups = list.groups(WorkspaceId(0), self.all_workspaces.get());
        let group = groups.iter().find(|g| g.app_id == app_id)?;
        Some(f(&list, group))
    }

    /// WLIST-003: a click on `app_id`'s button, at `anchor` in panel `panel`.
    pub fn click(self: &Rc<Self>, panel: u32, app_id: &str, anchor: (f32, f32, f32, f32)) {
        let action = self.with_group(app_id, |list, g| list.click(g));
        debug!(?action, "window list click");
        match action {
            Some(ClickAction::Focus(id)) => self.activate(id),
            Some(ClickAction::Minimize(id)) => self.minimize(id),
            Some(ClickAction::Launch(app)) => self.launch(&app),
            Some(ClickAction::ShowPicker(ids)) => {
                let titles: Vec<(WindowId, String)> = {
                    let list = self.list.borrow();
                    let groups = list.groups(WorkspaceId(0), true);
                    ids.iter()
                        .map(|id| {
                            let title = groups
                                .iter()
                                .flat_map(|g| g.windows.iter())
                                .find(|w| w.id == *id)
                                .map(|w| w.title.clone())
                                .unwrap_or_default();
                            (*id, title)
                        })
                        .collect()
                };
                let (entries, choices) = titles
                    .into_iter()
                    .map(|(id, title)| (self.title_or_name(app_id, title), Choice::Activate(id)))
                    .unzip();
                self.open_menu(panel, anchor, entries, choices);
            }
            None => {}
        }
    }

    /// WLIST-004: a middle click on `app_id`'s button.
    pub fn middle_click(self: &Rc<Self>, app_id: &str) {
        if let Some(ClickAction::Launch(app)) = self.with_group(app_id, |l, g| l.middle_click(g)) {
            self.launch(&app);
        }
    }

    /// WLIST-005: the right-click menu of `app_id`'s button.
    pub fn menu(&self, panel: u32, app_id: &str, anchor: (f32, f32, f32, f32)) {
        let launchable = self.command(app_id).is_some();
        let Some(items) = self.with_group(app_id, |l, g| l.menu(g, launchable)) else {
            return;
        };
        let (entries, choices) = items
            .into_iter()
            .map(|item| match item {
                MenuItem::Window { id, title } => {
                    (self.title_or_name(app_id, title), Choice::Activate(id))
                }
                MenuItem::NewWindow => ("New window".into(), Choice::Launch(app_id.into())),
                MenuItem::Pin => ("Pin to panel".into(), Choice::Pin(app_id.into())),
                MenuItem::Unpin => ("Unpin from panel".into(), Choice::Unpin(app_id.into())),
                MenuItem::CloseAll(ids) => {
                    let label = if ids.len() == 1 {
                        "Close window"
                    } else {
                        "Close all windows"
                    };
                    (label.into(), Choice::Close(ids))
                }
            })
            .unzip();
        self.open_menu(panel, anchor, entries, choices);
    }

    fn title_or_name(&self, app_id: &str, title: String) -> String {
        if title.is_empty() {
            self.apps.borrow().resolve(app_id, "").name
        } else {
            title
        }
    }

    fn open_menu(
        &self,
        panel: u32,
        anchor: (f32, f32, f32, f32),
        entries: Vec<String>,
        choices: Vec<Choice>,
    ) {
        // In place of the menu that was open.
        self.dismiss();
        *self.choices.borrow_mut() = choices;
        *self.pending_menu.borrow_mut() = Some(MenuRequest {
            panel,
            anchor,
            entries,
            kind: MenuKind::Entries,
        });
    }

    /// The menu a panel asked for, for its host to show.
    pub fn take_menu(&self) -> Option<MenuRequest> {
        self.pending_menu.borrow_mut().take()
    }

    /// Entry `index` of the open menu was chosen.
    pub fn choose(self: &Rc<Self>, index: usize) {
        let choice = self.choices.borrow().get(index).cloned();
        debug!(?choice, "menu entry chosen");
        if matches!(choice, Some(Choice::LeaveAnyway(_))) {
            self.choices.borrow_mut().clear();
        } else {
            self.dismiss();
        }
        match choice {
            Some(Choice::Activate(id)) => self.activate(id),
            Some(Choice::Launch(app)) => self.launch(&app),
            Some(Choice::Pin(app)) => {
                self.list.borrow_mut().pin(&app);
                self.refresh();
                self.save();
            }
            Some(Choice::Unpin(app)) => {
                self.list.borrow_mut().unpin(&app);
                self.refresh();
                self.save();
            }
            Some(Choice::Favourite(id)) => {
                self.favourites.borrow_mut().push(id);
                self.save_menu();
            }
            Some(Choice::Unfavourite(id)) => {
                self.favourites.borrow_mut().retain(|f| *f != id);
                self.save_menu();
            }
            Some(Choice::Close(ids)) => self.close(&ids),
            Some(Choice::LeaveAnyway(after)) => {
                self.send(ShellToCompositor::LogOut { force: true, after });
            }
            // Letting go of the menu said so.
            Some(Choice::Stay) | None => {}
        }
    }

    /// The open menu closed with nothing chosen.
    pub fn dismiss(&self) {
        let choices = std::mem::take(&mut *self.choices.borrow_mut());
        // SESS-004: of the windows that block logging out, only "anyway" goes on with it.
        // Else closing the last window much later would end the session.
        if choices.contains(&Choice::Stay) {
            self.send(ShellToCompositor::CancelLogOut);
        }
    }

    /// WLIST-008: `app_id`'s button was dragged to place `index`.
    pub fn moved(&self, app_id: &str, index: usize) {
        self.list
            .borrow_mut()
            .move_to(app_id, index, WorkspaceId(0), self.all_workspaces.get());
        self.refresh();
        self.save();
    }

    /// Whether the compositor asked for the application menu, once: its host opens it, or closes the
    /// menu that is open.
    pub fn take_menu_wanted(&self) -> bool {
        self.menu_wanted.take()
    }

    /// The panel that gave the keyboard back (PANEL-009), for its host to let go of it.
    pub fn take_released(&self) -> Option<u32> {
        self.released.take()
    }
}

fn read_file(path: &std::path::Path) -> Option<WindowListFile> {
    let text = std::fs::read_to_string(path).ok()?;
    match WindowListFile::parse(&text) {
        Ok(f) => Some(f),
        Err(e) => {
            warn!(%e, path = %path.display(), "ignoring the window-list file");
            None
        }
    }
}

fn read_menu_file(path: &std::path::Path) -> Option<MenuFile> {
    let text = std::fs::read_to_string(path).ok()?;
    match MenuFile::parse(&text) {
        Ok(f) => Some(f),
        Err(e) => {
            warn!(%e, path = %path.display(), "ignoring the menu's file");
            None
        }
    }
}

/// Write the file whole: a new file renamed over the old one.
fn write_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.new");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// A running panel: the Slint component and the window list it shows.
pub struct PanelHandle {
    panel: Panel,
    id: u32,
    shared: Rc<Shared>,
    timers: Vec<Timer>,
    /// The menu shown as a window of its own (the regular-window path).
    menu_window: Rc<RefCell<Option<MenuView>>>,
}

impl std::fmt::Debug for PanelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanelHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl PanelHandle {
    /// The Slint window the panel draws into.
    pub fn window(&self) -> &slint::Window {
        self.panel.window()
    }

    /// The Slint component, for its host to drive.
    pub fn component(&self) -> &Panel {
        &self.panel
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
        apply(&self.panel, &self.shared, settings);
    }

    /// PANEL-009: the panel has the keyboard, or no longer has it.
    pub fn set_keyboard(&self, active: bool) {
        if active && !self.panel.get_keyboard_active() {
            // Start on the focused window's button, else on the menu button.
            let at = self
                .shared
                .items()
                .iter()
                .position(|g| g.focused)
                .map_or(0, |i| i + 1);
            self.panel.set_focus_index(i32::try_from(at).unwrap_or(0));
        }
        self.panel.set_keyboard_active(active);
        if active {
            self.panel.invoke_take_keyboard();
        }
    }

    /// Apply the settings that arrive on `rx` while Slint's own event loop runs the panel (the
    /// regular-window path; the layer-shell path has its own loop).
    pub fn follow_settings(&mut self, rx: Receiver<ShellSettings>) {
        let panel = self.panel.clone_strong();
        let shared = self.shared.clone();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, POLL, move || {
            while let Ok(s) = rx.try_recv() {
                apply(&panel, &shared, &s);
            }
        });
        self.timers.push(timer);
    }

    /// Take the compositor's messages that arrive on `rx`, and show the window list's menus as
    /// windows of their own, while Slint's own event loop runs the panel (the regular-window
    /// path).
    pub fn follow_compositor(&mut self, rx: Receiver<CompositorToShell>) {
        let shared = self.shared.clone();
        let menu_window = self.menu_window.clone();
        let panel = self.panel.clone_strong();
        let dark = self.panel.get_dark();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, POLL, move || {
            while let Ok(m) = rx.try_recv() {
                shared.apply(m);
            }
            shared.poll_apps();
            if shared.take_menu_wanted() {
                let open = menu_window.borrow_mut().take();
                match open {
                    Some(m) => {
                        let _ = m.hide();
                        shared.dismiss();
                    }
                    None => panel.invoke_menu_clicked(),
                }
            }
            if let Some(req) = shared.take_menu()
                && let Err(e) = show_menu_window(&shared, &menu_window, &req, dark)
            {
                warn!(%e, "no window for the menu");
                shared.dismiss();
            }
        });
        self.timers.push(timer);
    }
}

/// The regular-window path's menu: a window that is the menu, closed by a choice or Esc.
fn show_menu_window(
    shared: &Rc<Shared>,
    slot: &Rc<RefCell<Option<MenuView>>>,
    req: &MenuRequest,
    dark: bool,
) -> Result<(), PlatformError> {
    if let Some(old) = slot.borrow_mut().take() {
        let _ = old.hide();
    }
    let w = slot.clone();
    let menu = MenuView::new(shared, req, dark, None, move || {
        if let Some(m) = w.borrow_mut().take() {
            let _ = m.hide();
        }
    })?;
    menu.show()?;
    *slot.borrow_mut() = Some(menu);
    Ok(())
}

/// A menu's entries as the model Slint shows.
pub fn entries_model(entries: &[String]) -> ModelRc<SharedString> {
    ModelRc::from(Rc::new(VecModel::from(
        entries
            .iter()
            .map(|e| SharedString::from(e.as_str()))
            .collect::<Vec<_>>(),
    )))
}

/// How often the regular-window panel looks for new settings and compositor messages.
const POLL: Duration = Duration::from_millis(100);

fn apply(panel: &Panel, shared: &Shared, settings: &ShellSettings) {
    panel.set_dark(settings.dark);
    shared.set_dark(settings.dark);
    shared.set_reduce_motion(settings.reduce_motion);
    shared.set_text_size(settings.text_size);
    shared.set_high_contrast(settings.high_contrast);
    shared.set_font(&settings.font);
    shared.dress(&panel.global::<Tokens>());
    shared.set_pointer_size(settings.pointer_size);
    shared.set_pointing(settings.pointing);
    panel.set_panel_height(settings.panel_height as f32);
    panel.set_vertical(settings.edge.is_vertical());
    shared.set_all_workspaces(settings.all_workspaces);
    shared.twelve_hours.set(settings.twelve_hours);
    panel.set_clock(shared.clock_text(settings.edge.is_vertical()));
}

/// How long from this many milliseconds into a second until just into the next, so that the clock shows
/// a new minute when it begins (PANEL-003-a).
fn until_next_second(millis: u32) -> Duration {
    // A leap second has up to 1999.
    Duration::from_millis(u64::from(1000 - millis % 1000) + 5)
}

/// Keep the clock of `panel` right, as long as there is one. Looked at every second, so that another time
/// zone or a clock that is set shows as soon.
fn keep_time(panel: slint::Weak<Panel>, shared: Rc<Shared>) {
    let wait = until_next_second(chrono::Local::now().timestamp_subsec_millis());
    Timer::single_shot(wait, move || {
        if let Some(p) = panel.upgrade() {
            p.set_clock(shared.clock_text(p.get_vertical()));
            keep_time(panel, shared);
        }
    });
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

/// The buttons for the list: WLIST-010 names from the desktop entries, or the most recent
/// window's title for an app without one.
fn to_items(
    wl: &WindowList,
    apps: &AppIndex,
    icons: &Icons,
    all_workspaces: bool,
) -> Vec<GroupItem> {
    let focused = wl.focused();
    wl.groups(WorkspaceId(0), all_workspaces)
        .iter()
        .map(|g| {
            let title = g.windows.first().map_or("", |w| w.title.as_str());
            let app = apps.resolve(g.app_id, title);
            GroupItem {
                app_id: g.app_id.into(),
                icon: icons.get(&app.icon),
                label: app.name.into(),
                count: i32::try_from(g.windows.len()).unwrap_or(i32::MAX),
                focused: g.windows.iter().any(|w| Some(w.id) == focused),
                urgent: g.urgent,
                pinned: g.pinned,
                running: g.running(),
            }
        })
        .collect()
}

fn anchor(x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
    (x, y, w, h)
}

/// Create panel `id` on the current thread's Slint platform, showing `shared`'s window list.
pub fn build(
    opts: PanelOptions,
    shared: Rc<Shared>,
    id: u32,
) -> Result<PanelHandle, PlatformError> {
    let panel = Panel::new()?;
    panel.set_groups(ModelRc::from(shared.items.clone()));

    let s = shared.clone();
    panel.on_group_clicked(move |app_id, x, y, w, h| s.click(id, &app_id, anchor(x, y, w, h)));
    let s = shared.clone();
    panel.on_group_middle_clicked(move |app_id| s.middle_click(&app_id));
    let s = shared.clone();
    panel.on_group_menu(move |app_id, x, y, w, h| s.menu(id, &app_id, anchor(x, y, w, h)));
    let s = shared.clone();
    panel.on_group_moved(move |app_id, index| {
        s.moved(&app_id, usize::try_from(index).unwrap_or(0));
    });
    let s = shared.clone();
    panel.on_keyboard_done(move || s.released.set(Some(id)));
    let (s, weak) = (shared.clone(), panel.as_weak());
    panel.on_menu_clicked(move || {
        if let Some(p) = weak.upgrade() {
            let (gap, along, across) = (p.get_gap(), p.get_menu_size(), p.get_across());
            let (w, h) = if p.get_vertical() {
                (across, along)
            } else {
                (along, across)
            };
            s.main_menu(id, anchor(gap, gap, w, h));
        }
    });
    let (s, weak) = (shared.clone(), panel.as_weak());
    panel.on_clock_clicked(move || {
        if let Some(p) = weak.upgrade() {
            let (gap, along, across) = (p.get_gap(), p.get_clock_size(), p.get_across());
            let size = p.window().size().to_logical(p.window().scale_factor());
            s.calendar(
                id,
                if p.get_vertical() {
                    anchor(gap, size.height - along - gap, across, along)
                } else {
                    anchor(size.width - along - gap, gap, along, across)
                },
            );
        }
    });
    keep_time(panel.as_weak(), shared.clone());

    let handle = PanelHandle {
        panel,
        id,
        shared,
        timers: Vec::new(),
        menu_window: Rc::new(RefCell::new(None)),
    };
    handle.apply(&opts.settings);
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use stormdesk_proto::ipc::ShellWindow;

    use super::*;

    fn apps(shared: &Shared, all_workspaces: bool) -> Vec<String> {
        let (list, apps) = (shared.list.borrow(), shared.apps.borrow());
        to_items(&list, &apps, &shared.icons.borrow(), all_workspaces)
            .iter()
            .map(|g| g.app_id.to_string())
            .collect()
    }

    fn demo() -> Rc<Shared> {
        Shared::new(
            PanelOptions {
                demo: true,
                ..PanelOptions::default()
            },
            Wiring::default(),
        )
    }

    /// PANEL-003-c.
    #[test]
    fn panel_003_c_the_settings_app_with_our_page_is_used() {
        assert_eq!(time_command(true), ["stormsettings", "date-time"]);
        assert_eq!(
            time_command(false),
            ["stormdesk-settings", "--page", "Date & Time"]
        );
    }

    /// PANEL-003-a: the clock is looked at within 100 ms of each second's begin.
    #[test]
    fn panel_003_a_the_clock_is_looked_at_as_a_second_begins() {
        for millis in [0, 1, 500, 999, 1000, 1999] {
            let at = u128::from(millis % 1000) + until_next_second(millis).as_millis();
            assert!((1000..1100).contains(&at), "{millis}: {at}");
        }
    }

    /// PANEL-003: 24 hours or twice 12 as the user says; no half of the day on a vertical panel.
    #[test]
    fn the_clock_counts_as_the_user_says() {
        let shared = Shared::new(PanelOptions::default(), Wiring::default());
        shared.twelve_hours.set(Some(true));
        assert!(shared.clock_text(false).ends_with('M'));
        assert!(!shared.clock_text(true).ends_with('M'));
        shared.twelve_hours.set(Some(false));
        assert_eq!(shared.clock_text(false).len(), 5);
    }

    /// MENU-001: the menu button asks for the application menu. MENU-009: apps that come later are in
    /// it, and favourites that are not installed are left out.
    #[test]
    fn menu_009_the_menu_follows_the_apps() {
        let (tx, app_changes) = std::sync::mpsc::channel();
        let shared = Shared::new(
            PanelOptions::default(),
            Wiring {
                app_changes: Some(app_changes),
                ..Wiring::default()
            },
        );
        shared.main_menu(1, (4.0, 4.0, 80.0, 32.0));
        assert!(shared.take_menu().unwrap().kind == MenuKind::Apps);
        assert!(shared.menu_favourites().is_empty() && shared.menu_categories().is_empty());

        let mut index = AppIndex::new();
        let entry = "[Desktop Entry]\nType=Application\nName=Terminal\nCategories=System;\n";
        index.insert("stormdesk-terminal.desktop", entry, None);
        tx.send(index).unwrap();
        shared.poll_apps();
        let terminal = [(
            "stormdesk-terminal.desktop".to_owned(),
            "Terminal".to_owned(),
        )];
        assert_eq!(shared.menu_favourites(), terminal);
        assert_eq!(shared.menu_categories(), [Category::System]);
        assert_eq!(shared.menu_apps(Some(Category::System)), terminal);
        assert_eq!(shared.menu_search("term"), terminal);
        assert!(!shared.can_log_out(), "without a compositor");
    }

    /// window-list.all-workspaces (#56): the window on another workspace shows only with it on.
    #[test]
    fn all_workspaces_setting_widens_the_list() {
        let shared = demo();
        let (here, all) = (apps(&shared, false), apps(&shared, true));
        assert!(!here.iter().any(|l| l == "org.stormdesk.Music"), "{here:?}");
        assert!(all.iter().any(|l| l == "org.stormdesk.Music"), "{all:?}");
        assert_eq!(all.len(), here.len() + 1);
    }

    /// WLIST-010: an entry's name labels the button; an unknown app shows its window's title.
    #[test]
    fn labels_come_from_desktop_entries() {
        let mut index = AppIndex::new();
        index.insert(
            "org.stormdesk.Editor.desktop",
            "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=editor\n",
            None,
        );
        let shared = Shared::new(
            PanelOptions {
                demo: true,
                ..PanelOptions::default()
            },
            Wiring {
                apps: index,
                ..Wiring::default()
            },
        );
        let labels: Vec<String> = shared.items().iter().map(|g| g.label.to_string()).collect();
        assert!(labels.contains(&"Text Editor".to_string()), "{labels:?}");
        assert!(
            labels.contains(&"Terminal — build".to_string()),
            "{labels:?}"
        );
    }

    /// SESS-004-c: the list of windows that block logging out, and what each way out of it asks
    /// of the compositor.
    #[test]
    fn sess_004_c_blocking_windows() {
        let asked = |leave: &dyn Fn(&Rc<Shared>)| {
            let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            theirs
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let shared = Shared::new(
                PanelOptions::default(),
                Wiring {
                    requests: Some(Requests::from_stream(ours)),
                    ..Wiring::default()
                },
            );
            let w = |id, title: &str| ShellWindow {
                id: WindowId(id),
                app_id: "editor".into(),
                title: title.into(),
                minimized: false,
                urgent: false,
            };
            shared.apply(CompositorToShell::Windows {
                windows: vec![w(1, "Saved"), w(2, "Unsaved")],
                focused: None,
            });
            shared.apply(CompositorToShell::LogOutBlocked {
                windows: vec![WindowId(2)],
            });
            let entries = shared.take_menu().unwrap().entries;
            assert_eq!(
                entries,
                ["Still open: Unsaved", "Log out anyway", "Stay logged in"]
            );
            leave(&shared);
            // Closing some other menu later says nothing more.
            shared.main_menu(1, (0.0, 0.0, 0.0, 0.0));
            shared.dismiss();
            let mut asked = Vec::new();
            while let Ok(m) = stormdesk_proto::ipc::read_frame::<_, ShellToCompositor>(&mut theirs)
            {
                asked.push(m);
            }
            asked
        };
        let stay = ShellToCompositor::CancelLogOut;
        assert_eq!(asked(&|s| s.dismiss()), std::slice::from_ref(&stay));
        assert_eq!(asked(&|s| s.choose(2)), std::slice::from_ref(&stay));
        assert_eq!(
            asked(&|s| s.choose(1)),
            [ShellToCompositor::LogOut {
                force: true,
                after: After::LogIn,
            }]
        );
        let window = WindowId(2);
        assert_eq!(
            asked(&|s| s.choose(0)),
            [stay, ShellToCompositor::ActivateWindow { window }]
        );
    }

    /// SESS-005-a: shutting down asks the windows to close first, and "anyway" still shuts down.
    #[test]
    fn sess_005_a_shutting_down() {
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let shared = Shared::new(
            PanelOptions::default(),
            Wiring {
                requests: Some(Requests::from_stream(ours)),
                ends_machine: true,
                ..Wiring::default()
            },
        );
        assert!(shared.can_end_machine());
        shared.leave(After::ShutDown);
        shared.apply(CompositorToShell::LogOutBlocked {
            windows: Vec::new(),
        });
        let entries = shared.take_menu().unwrap().entries;
        assert_eq!(entries, ["Shut down anyway", "Stay logged in"]);
        shared.choose(0);
        for force in [false, true] {
            let asked: ShellToCompositor = stormdesk_proto::ipc::read_frame(&mut theirs).unwrap();
            let after = After::ShutDown;
            assert_eq!(asked, ShellToCompositor::LogOut { force, after });
        }
        // Without a compositor, or where nothing carries it out, it is not offered.
        let alone = Wiring {
            ends_machine: true,
            ..Wiring::default()
        };
        assert!(!Shared::new(PanelOptions::default(), alone).can_end_machine());
    }

    /// COMP-024-b: the compositor hears of the colour scheme when it changes, and only then.
    #[test]
    fn comp_024_b_the_compositor_hears_the_colour_scheme() {
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let shared = Shared::new(
            PanelOptions::default(),
            Wiring {
                requests: Some(Requests::from_stream(ours)),
                ..Wiring::default()
            },
        );
        for dark in [false, true, true, false] {
            shared.set_dark(dark);
        }
        // THEME-007: high contrast likewise.
        for on in [false, true, true] {
            shared.set_high_contrast(on);
        }
        // THEME-013: the font likewise.
        for family in ["", "Some Sans", "Some Sans"] {
            shared.set_font(family);
        }
        // COMP-013: reduced motion likewise.
        for on in [false, true, true] {
            shared.set_reduce_motion(on);
        }
        // THEME-011: the pointer's size likewise.
        for size in [32, 48, 48, 32] {
            shared.set_pointer_size(size);
        }
        // THEME-012: the text's size likewise.
        for percent in [100, 130, 130] {
            shared.set_text_size(percent);
        }
        // COMP-026: mice and touchpads likewise.
        let left = Pointing {
            left_handed: true,
            ..Pointing::default()
        };
        for pointing in [Pointing::default(), left, left] {
            shared.set_pointing(pointing);
        }
        drop(shared);
        let mut told = Vec::new();
        while let Ok(m) = stormdesk_proto::ipc::read_frame::<_, ShellToCompositor>(&mut theirs) {
            told.push(m);
        }
        let scheme = |dark| ShellToCompositor::SetColorScheme { dark };
        let still = ShellToCompositor::SetReduceMotion { on: true };
        let size = |size| ShellToCompositor::SetCursorSize { size };
        assert_eq!(
            told,
            [
                scheme(true),
                scheme(false),
                ShellToCompositor::SetHighContrast { on: true },
                ShellToCompositor::SetFont {
                    family: "Some Sans".into()
                },
                still,
                size(48),
                size(32),
                ShellToCompositor::SetTextSize { percent: 130 },
                ShellToCompositor::SetPointing(left)
            ]
        );
    }

    /// The compositor's feed replaces the list's windows (#21).
    #[test]
    fn the_feed_replaces_the_windows() {
        let shared = Shared::new(PanelOptions::default(), Wiring::default());
        assert!(shared.items().is_empty());
        let w = |id, app: &str, urgent| ShellWindow {
            id: WindowId(id),
            app_id: app.into(),
            title: format!("{app} {id}"),
            minimized: false,
            urgent,
        };
        shared.apply(CompositorToShell::Windows {
            windows: vec![w(1, "term", false), w(2, "chat", true)],
            focused: Some(WindowId(1)),
        });
        let items = shared.items();
        assert_eq!(items.len(), 2);
        assert!(items[0].focused && items[0].running);
        assert!(items[1].urgent, "WLIST-006");
        shared.apply(CompositorToShell::Windows {
            windows: vec![w(2, "chat", false)],
            focused: Some(WindowId(2)),
        });
        let items = shared.items();
        assert_eq!(items.len(), 1);
        assert!(!items[0].urgent);
    }

    /// WLIST-005: the right-click menu's entries do what they say; pins persist (WLIST-002).
    #[test]
    fn menu_entries_and_pins_persist() {
        let dir = std::env::temp_dir().join(format!("sd-wl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("stormdesk/window-list.toml");
        let mut index = AppIndex::new();
        index.insert(
            "term.desktop",
            "[Desktop Entry]\nType=Application\nName=Terminal\nExec=true\n",
            None,
        );
        let shared = Shared::new(
            PanelOptions::default(),
            Wiring {
                apps: index.clone(),
                file: Some(file.clone()),
                ..Wiring::default()
            },
        );
        shared.apply(CompositorToShell::Windows {
            windows: vec![ShellWindow {
                id: WindowId(1),
                app_id: "term".into(),
                title: "shell".into(),
                minimized: false,
                urgent: false,
            }],
            focused: None,
        });
        shared.menu(1, "term", (10.0, 4.0, 120.0, 32.0));
        let req = shared.take_menu().unwrap();
        assert_eq!(req.panel, 1);
        assert_eq!(req.anchor, (10.0, 4.0, 120.0, 32.0));
        assert_eq!(
            req.entries,
            ["shell", "New window", "Pin to panel", "Close window"]
        );
        shared.choose(2);
        assert!(shared.items()[0].pinned);
        assert!(file.exists());

        // Without a compositor link, "close" acts on the list itself; the pinned button stays.
        shared.menu(1, "term", (0.0, 0.0, 0.0, 0.0));
        shared.take_menu().unwrap();
        shared.choose(3);
        let items = shared.items();
        assert_eq!(items.len(), 1);
        assert!(items[0].pinned && !items[0].running);

        // A new window list reads the pin back.
        let again = Shared::new(
            PanelOptions::default(),
            Wiring {
                apps: index,
                file: Some(file),
                ..Wiring::default()
            },
        );
        assert_eq!(again.items()[0].app_id, "term");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// WLIST-003-b: a click on a group of several windows, one focused, lists them most recent
    /// first; choosing one activates it.
    #[test]
    fn wlist_003_b_picker() {
        let shared = demo();
        // Focus a terminal so its group is the focused one.
        shared.list.borrow_mut().focus(WindowId(1));
        shared.click(2, "org.stormdesk.Terminal", (0.0, 0.0, 1.0, 1.0));
        let req = shared.take_menu().unwrap();
        assert_eq!(req.entries, ["Terminal", "Terminal — build"]);
        shared.choose(1);
        assert_eq!(shared.list.borrow().focused(), Some(WindowId(2)));
    }

    /// WLIST-008: a drop moves the button and the order is saved.
    #[test]
    fn drop_moves_the_button() {
        let shared = demo();
        let before = apps(&shared, false);
        assert_eq!(before[0], "org.stormdesk.Files");
        shared.moved("org.stormdesk.Files", 2);
        let after = apps(&shared, false);
        assert_eq!(after[2], "org.stormdesk.Files", "{after:?}");
    }
}
