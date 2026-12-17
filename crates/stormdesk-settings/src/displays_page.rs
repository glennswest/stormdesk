//! The Displays page (SET-006): the connected monitors drawn to scale, dragged into place, each
//! with a mode, refresh rate and scale and one primary. Apply tries the arrangement out; a
//! dialog then counts down and reverts it unless the user keeps it. Keeping saves it to the
//! user's arrangements file for this set of monitors, which the compositor reads (COMP-015).
//!
//! Which monitor is primary is part of the saved arrangement, so a new primary takes effect when
//! the arrangement is kept.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::displays::{Countdown, Layout, Rect, SCALES};
use stormdesk_proto::displays::{Arrangement, ArrangementFile};
use tracing::{info, warn};

use crate::outputs::{FromLink, Link};
use crate::ui::{MonitorBox, SettingsWindow};

/// The monitor canvas, in logical pixels (as `ui/settings.slint` sizes it), and the margin kept
/// around the monitors.
const CANVAS: (f32, f32) = (560.0, 240.0);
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
    selected: usize,
    status: String,
    /// The canvas's mapping: desktop bounds and pixels per logical pixel, with the offset.
    view: (Rect, f32, (f32, f32)),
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

fn read_arrangements(path: &std::path::Path) -> Vec<Arrangement> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| ArrangementFile::parse(&t).ok())
        .map(|f| f.arrangement)
        .unwrap_or_default()
}

impl Page {
    fn saved(&self) -> (Vec<Arrangement>, Vec<Arrangement>) {
        (
            self.files
                .user
                .as_deref()
                .map(read_arrangements)
                .unwrap_or_default(),
            read_arrangements(&self.files.admin),
        )
    }

    fn handle(&mut self, e: FromLink) {
        match e {
            FromLink::Monitors(displays) => {
                if self.waiting.is_some() || self.countdown.is_some() {
                    // The applied arrangement coming back; the page already shows it.
                    return;
                }
                let (user, admin) = self.saved();
                let now = Layout::new(displays, &[&user, &admin]);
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
        self.previous = None;
        match self.save() {
            Ok(()) => info!("display settings kept"),
            Err(e) => {
                warn!(%e, "display settings not saved");
                self.status = format!("The display settings could not be saved: {e}");
            }
        }
    }

    fn save(&self) -> Result<(), String> {
        let path = self
            .files
            .user
            .as_deref()
            .ok_or("there is no configuration directory")?;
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
        file.save(self.layout.arrangement());
        let text = file.to_toml().map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        // Written whole, then renamed over the old one: the compositor never reads half a file.
        let new = path.with_extension("toml.new");
        std::fs::write(&new, text).map_err(|e| e.to_string())?;
        std::fs::rename(&new, path).map_err(|e| e.to_string())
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
        let k = if b.w > 0 && b.h > 0 {
            ((CANVAS.0 - 2.0 * MARGIN) / b.w as f32).min((CANVAS.1 - 2.0 * MARGIN) / b.h as f32)
        } else {
            1.0
        };
        let off = (
            (CANVAS.0 - b.w as f32 * k) / 2.0,
            (CANVAS.1 - b.h as f32 * k) / 2.0,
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
            w.set_selected_name(describe(d).into());
            w.set_selected_primary(d.primary);
        }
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
        let changed = !news.is_empty() || page.countdown.is_some();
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
