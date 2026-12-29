//! The Displays page (SET-006): the connected monitors drawn to scale, dragged into place, each
//! with a mode, refresh rate and scale and one primary. Apply tries the arrangement out; a
//! dialog then counts down and reverts it unless the user keeps it. Keeping saves it to the
//! user's arrangements file for this set of monitors, which the compositor reads (COMP-015).
//!
//! Which monitor is primary is part of the saved arrangement, so a new primary takes effect when
//! the arrangement is kept.
//!
//! With more than one monitor connected the page also says how they are used (COMP-027). That choice
//! goes through the user's file alone: it is written there at once, the compositor follows the file, and
//! what was there before is written back unless the user keeps the choice.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::displays::{Countdown, Layout, Rect, SCALES};
use stormdesk_proto::displays::{
    ArrangementFile, MonitorName, Rotation, Screens, ScreensFor, screens_for,
};
use tracing::{info, warn};

use crate::outputs::{FromLink, Link};
use crate::ui::{MonitorBox, SettingsWindow};

/// The monitor canvas's width, in logical pixels (as `ui/settings.slint` sizes it), and the margin kept
/// around the monitors. Its height is the window's to say.
const CANVAS_WIDTH: f32 = 560.0;
const MARGIN: f32 = 16.0;

/// How often the page looks for news from the link and updates the countdown.
const POLL: Duration = Duration::from_millis(50);

/// Where the page saves, where it reads the administrator's default, and how long it waits
/// before reverting.
#[derive(Debug, Clone)]
pub struct Files {
    pub user: Option<PathBuf>,
    pub admin: PathBuf,
    pub revert_after: Duration,
}

/// What the page is waiting for from the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Apply,
    Revert,
}

struct Page {
    link: Link,
    files: Files,
    /// The arrangement on the page, as the user edits it.
    layout: Layout,
    /// The arrangement in use.
    base: Layout,
    /// The arrangement in use before the last apply, while the countdown runs.
    previous: Option<Layout>,
    countdown: Option<Countdown>,
    waiting: Option<Waiting>,
    /// The identity and connector of every connected monitor, used or not.
    connected: Vec<(String, String)>,
    /// How they are used.
    screens: Screens,
    /// While the countdown runs for a choice of how they are used: what to put back.
    screens_before: Option<ScreensFor>,
    selected: usize,
    status: String,
    /// The canvas's mapping: desktop bounds and pixels per logical pixel, with the offset.
    view: (Rect, f32, (f32, f32)),
    /// The canvas's height when it was last shown.
    height: f32,
    /// The monitors' boxes. Rows change in place, so a box being dragged is not made again
    /// under the pointer.
    boxes: Rc<VecModel<MonitorBox>>,
}

/// The page, while it lives.
pub struct DisplaysPage {
    _poll: Timer,
}

impl std::fmt::Debug for DisplaysPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DisplaysPage").finish_non_exhaustive()
    }
}

pub(crate) fn read_file(path: &std::path::Path) -> ArrangementFile {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| ArrangementFile::parse(&t).ok())
        .unwrap_or_default()
}

/// Change the arrangements file at `path`, which need not be there.
pub(crate) fn change_file(
    path: &std::path::Path,
    change: impl FnOnce(&mut ArrangementFile),
) -> Result<(), String> {
    let mut file = match std::fs::read_to_string(path) {
        Ok(text) => ArrangementFile::parse(&text).unwrap_or_else(|e| {
            // A file the compositor cannot read is moved aside, not lost.
            warn!(%e, "the arrangements file is moved aside");
            let _ = std::fs::rename(path, path.with_extension("toml.rejected"));
            ArrangementFile::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ArrangementFile::default(),
        Err(e) => return Err(e.to_string()),
    };
    change(&mut file);
    let text = file.to_toml().map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Written whole, then renamed over the old one: the compositor never reads half a file.
    let new = path.with_extension("toml.new");
    std::fs::write(&new, text).map_err(|e| e.to_string())?;
    std::fs::rename(&new, path).map_err(|e| e.to_string())
}

/// Monitors, given by identity and connector, as the file names them.
fn names(connected: &[(String, String)]) -> Vec<MonitorName<'_>> {
    connected
        .iter()
        .map(|(identity, connector)| MonitorName {
            identity,
            connector,
        })
        .collect()
}

/// How the page names a rotation of the picture (COMP-029).
fn turn_label(rotation: Rotation) -> &'static str {
    match rotation {
        Rotation::Normal => "Normal",
        Rotation::Left => "Turned left",
        Rotation::UpsideDown => "Upside down",
        Rotation::Right => "Turned right",
    }
}

/// What the page calls each way to use the monitors.
fn screens_label(s: Screens) -> &'static str {
    match s {
        Screens::Extend => "Extend the desktop",
        Screens::Mirror => "Mirror",
        Screens::External => "External only",
        Screens::BuiltIn => "Built-in only",
    }
}

impl Page {
    fn saved(&self) -> (ArrangementFile, ArrangementFile) {
        (
            self.files
                .user
                .as_deref()
                .map(read_file)
                .unwrap_or_default(),
            read_file(&self.files.admin),
        )
    }

    /// The ways there are to use the connected monitors.
    fn choices(&self) -> Vec<Screens> {
        let connectors: Vec<String> = self.connected.iter().map(|(_, c)| c.clone()).collect();
        Screens::choices(&connectors)
    }

    /// Use the monitors in the way with this number, until the time runs out or the user keeps it.
    fn choose_screens(&mut self, choice: usize) {
        let Some(&screens) = self.choices().get(choice) else {
            return;
        };
        if self.waiting.is_some() || self.countdown.is_some() || screens == self.screens {
            return;
        }
        let these = names(&self.connected);
        let (before, now) = (
            ScreensFor::new(&these, self.screens),
            ScreensFor::new(&these, screens),
        );
        if let Err(e) = self.change_file(|f| now.save(&mut f.screens)) {
            self.status = format!("This could not be saved: {e}");
            return;
        }
        // An arrangement that is not applied yet was for the monitors that were used.
        self.layout = self.base.clone();
        self.screens = screens;
        self.screens_before = Some(before);
        self.countdown = Some(Countdown::start(Instant::now(), self.files.revert_after));
        self.status.clear();
    }

    /// Put back how the monitors were used before the choice that is not kept.
    fn revert_screens(&mut self, before: ScreensFor) {
        self.countdown = None;
        self.screens = before.show;
        if let Err(e) = self.change_file(|f| before.save(&mut f.screens)) {
            warn!(%e, "how the monitors were used is not put back");
            self.status = format!("The previous display settings could not be restored: {e}");
        }
    }

    fn handle(&mut self, e: FromLink) {
        match e {
            FromLink::Monitors { used, connected } => {
                let others = connected != self.connected;
                self.connected = connected;
                if others && let Some(before) = self.screens_before.take() {
                    // A monitor came or went before the choice was kept: it is not remembered.
                    self.revert_screens(before);
                }
                if self.waiting.is_some()
                    || (self.countdown.is_some() && self.screens_before.is_none())
                {
                    // The applied arrangement coming back; the page already shows it.
                    return;
                }
                let (user, admin) = self.saved();
                self.screens = screens_for(
                    user.screens.iter().chain(&admin.screens),
                    &names(&self.connected),
                );
                let now = Layout::new(used, &[&user.arrangement, &admin.arrangement]);
                let same_monitors = connectors(&now) == connectors(&self.base);
                if self.layout == self.base || !same_monitors {
                    self.layout = now.clone();
                    self.selected = self.selected.min(now.displays.len().saturating_sub(1));
                }
                self.base = now;
            }
            FromLink::Applied(ok) => match self.waiting.take() {
                Some(Waiting::Apply) if ok => {
                    self.previous = Some(std::mem::replace(&mut self.base, self.layout.clone()));
                    self.countdown =
                        Some(Countdown::start(Instant::now(), self.files.revert_after));
                    self.status.clear();
                }
                Some(Waiting::Apply) => {
                    self.status = "These display settings could not be applied.".into();
                    self.layout = self.base.clone();
                }
                Some(Waiting::Revert) => {
                    self.base = self.layout.clone();
                    if !ok {
                        self.status = "The previous display settings could not be restored.".into();
                    }
                }
                None => {}
            },
        }
    }

    fn apply(&mut self) {
        if self.waiting.is_some() || self.countdown.is_some() || self.layout == self.base {
            return;
        }
        self.waiting = Some(Waiting::Apply);
        self.link.apply(self.layout.clone());
    }

    fn revert(&mut self) {
        if let Some(before) = self.screens_before.take() {
            return self.revert_screens(before);
        }
        let Some(previous) = self.previous.take() else {
            return;
        };
        self.countdown = None;
        self.waiting = Some(Waiting::Revert);
        self.layout = previous.clone();
        self.link.apply(previous);
        info!("display settings reverted");
    }

    /// Save the applied arrangement for this set of monitors.
    fn keep(&mut self) {
        if self.countdown.take().is_none() {
            return;
        }
        if self.screens_before.take().is_some() {
            // It is in the file already.
            return;
        }
        self.previous = None;
        let arrangement = self.layout.arrangement();
        match self.change_file(|f| f.save(arrangement)) {
            Ok(()) => info!("display settings kept"),
            Err(e) => {
                warn!(%e, "display settings not saved");
                self.status = format!("The display settings could not be saved: {e}");
            }
        }
    }

    /// Change the user's file.
    fn change_file(&self, change: impl FnOnce(&mut ArrangementFile)) -> Result<(), String> {
        let path = self
            .files
            .user
            .as_deref()
            .ok_or("there is no configuration directory")?;
        change_file(path, change)
    }

    /// The canvas position of a desktop point, and back.
    fn to_canvas(&self, p: (i32, i32)) -> (f32, f32) {
        let (b, k, off) = self.view;
        (
            (p.0 - b.x) as f32 * k + off.0,
            (p.1 - b.y) as f32 * k + off.1,
        )
    }

    fn to_desktop(&self, p: (f32, f32)) -> (i32, i32) {
        let (b, k, off) = self.view;
        (
            ((p.0 - off.0) / k).round() as i32 + b.x,
            ((p.1 - off.1) / k).round() as i32 + b.y,
        )
    }

    fn show(&mut self, w: &SettingsWindow) {
        let b = self.layout.bounds();
        self.height = w.get_canvas_height();
        let canvas = (CANVAS_WIDTH, self.height);
        let k = if b.w > 0 && b.h > 0 {
            ((canvas.0 - 2.0 * MARGIN) / b.w as f32).min((canvas.1 - 2.0 * MARGIN) / b.h as f32)
        } else {
            1.0
        };
        let off = (
            (canvas.0 - b.w as f32 * k) / 2.0,
            (canvas.1 - b.h as f32 * k) / 2.0,
        );
        self.view = (b, k, off);
        let boxes: Vec<MonitorBox> = self
            .layout
            .displays
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let r = d.rect();
                let (x, y) = self.to_canvas((r.x, r.y));
                MonitorBox {
                    label: d.connector.clone().into(),
                    x,
                    y,
                    width: r.w as f32 * k,
                    height: r.h as f32 * k,
                    primary: d.primary,
                    selected: i == self.selected,
                }
            })
            .collect();
        if self.boxes.row_count() == boxes.len() {
            for (i, b) in boxes.into_iter().enumerate() {
                if self.boxes.row_data(i).as_ref() != Some(&b) {
                    self.boxes.set_row_data(i, b);
                }
            }
        } else {
            self.boxes.set_vec(boxes);
        }
        if let Some(d) = self.layout.displays.get(self.selected) {
            let modes: Vec<SharedString> = d.modes.iter().map(|m| m.label().into()).collect();
            w.set_modes(ModelRc::from(Rc::new(VecModel::from(modes))));
            w.set_mode_index(index(d.modes.iter().position(|m| *m == d.mode)));
            let scales: Vec<SharedString> = SCALES
                .iter()
                .map(|s| format!("{}%", (s * 100.0).round()).into())
                .collect();
            w.set_scales(ModelRc::from(Rc::new(VecModel::from(scales))));
            w.set_scale_index(index(
                SCALES.iter().position(|s| (s - d.scale).abs() < 1e-6),
            ));
            let turns: Vec<SharedString> = Rotation::ALL
                .iter()
                .map(|r| turn_label(*r).into())
                .collect();
            w.set_rotations(ModelRc::from(Rc::new(VecModel::from(turns))));
            w.set_rotation_index(index(Rotation::ALL.iter().position(|r| *r == d.rotation)));
            w.set_selected_name(describe(d).into());
            w.set_selected_primary(d.primary);
        }
        let choices = self.choices();
        let labels: Vec<SharedString> = choices.iter().map(|s| screens_label(*s).into()).collect();
        w.set_screens(ModelRc::from(Rc::new(VecModel::from(labels))));
        w.set_screens_index(index(choices.iter().position(|s| *s == self.screens)));
        w.set_can_apply(
            self.layout != self.base && self.waiting.is_none() && self.countdown.is_none(),
        );
        let now = Instant::now();
        w.set_confirming(self.countdown.is_some());
        w.set_seconds_left(self.countdown.map_or(0, |c| {
            i32::try_from(c.seconds_left(now)).unwrap_or(i32::MAX)
        }));
        w.set_displays_status(self.status.clone().into());
    }
}

fn index(i: Option<usize>) -> i32 {
    i.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)
}

fn describe(d: &stormdesk_model::displays::Display) -> String {
    if d.identity.is_empty() {
        d.connector.clone()
    } else {
        format!("{} ({})", d.identity, d.connector)
    }
}

fn connectors(l: &Layout) -> Vec<&str> {
    let mut c: Vec<&str> = l.displays.iter().map(|d| d.connector.as_str()).collect();
    c.sort_unstable();
    c
}

/// Run the Displays page in `w` over `link`.
pub fn attach(w: &SettingsWindow, link: Link, files: Files) -> DisplaysPage {
    let boxes = Rc::new(VecModel::default());
    w.set_monitors(ModelRc::from(boxes.clone()));
    let page = Rc::new(RefCell::new(Page {
        boxes,
        link,
        files,
        layout: Layout::default(),
        base: Layout::default(),
        previous: None,
        countdown: None,
        waiting: None,
        connected: Vec::new(),
        screens: Screens::Extend,
        screens_before: None,
        selected: 0,
        status: String::new(),
        view: (
            Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            1.0,
            (0.0, 0.0),
        ),
        height: 0.0,
    }));

    // Each callback changes the page, then shows it again.
    let on = |f: fn(&mut Page, i32, (f32, f32))| {
        let page = page.clone();
        let weak = w.as_weak();
        move |i: i32, p: (f32, f32)| {
            if let Some(w) = weak.upgrade() {
                let mut page = page.borrow_mut();
                f(&mut page, i, p);
                page.show(&w);
            }
        }
    };
    let selected = on(|p, i, _| p.selected = usize::try_from(i).unwrap_or(0));
    w.on_monitor_selected(move |i| selected(i, (0.0, 0.0)));
    let dropped = on(|p, i, at| {
        let i = usize::try_from(i).unwrap_or(0);
        let to = p.to_desktop(at);
        p.selected = i;
        p.layout.drop_at(i, to);
    });
    w.on_monitor_dropped(move |i, x, y| dropped(i, (x, y)));
    let mode = on(|p, i, _| {
        let s = p.selected;
        let chosen = p
            .layout
            .displays
            .get(s)
            .and_then(|d| d.modes.get(usize::try_from(i).ok()?).copied());
        if let Some(m) = chosen {
            p.layout.set_mode(s, m);
        }
    });
    w.on_mode_chosen(move |i| mode(i, (0.0, 0.0)));
    let scale = on(|p, i, _| {
        if let Some(s) = usize::try_from(i).ok().and_then(|i| SCALES.get(i)) {
            p.layout.set_scale(p.selected, *s);
        }
    });
    w.on_scale_chosen(move |i| scale(i, (0.0, 0.0)));
    let rotation = on(|p, i, _| {
        if let Some(r) = usize::try_from(i).ok().and_then(|i| Rotation::ALL.get(i)) {
            p.layout.set_rotation(p.selected, *r);
        }
    });
    w.on_rotation_chosen(move |i| rotation(i, (0.0, 0.0)));
    let screens = on(|p, i, _| {
        if let Ok(i) = usize::try_from(i) {
            p.choose_screens(i);
        }
    });
    w.on_screens_chosen(move |i| screens(i, (0.0, 0.0)));
    let primary = on(|p, _, _| {
        p.layout.set_primary(p.selected);
    });
    w.on_make_primary(move || primary(0, (0.0, 0.0)));
    let apply = on(|p, _, _| p.apply());
    w.on_apply_displays(move || apply(0, (0.0, 0.0)));
    let keep = on(|p, _, _| p.keep());
    w.on_keep_displays(move || keep(0, (0.0, 0.0)));
    let revert = on(|p, _, _| p.revert());
    w.on_revert_displays(move || revert(0, (0.0, 0.0)));

    // News from the link, and the countdown: revert when it runs out (SET-006).
    let poll = Timer::default();
    let weak = w.as_weak();
    poll.start(TimerMode::Repeated, POLL, move || {
        let Some(w) = weak.upgrade() else {
            return;
        };
        let mut page = page.borrow_mut();
        let news: Vec<FromLink> = page.link.events.try_iter().collect();
        let changed = !news.is_empty()
            || page.countdown.is_some()
            || (page.height - w.get_canvas_height()).abs() > 0.5;
        for e in news {
            page.handle(e);
        }
        if page.countdown.is_some_and(|c| c.expired(Instant::now())) {
            page.revert();
        }
        if changed {
            page.show(&w);
        }
    });
    DisplaysPage { _poll: poll }
}
