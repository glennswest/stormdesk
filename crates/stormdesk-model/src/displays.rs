//! The Displays page (SET-006): the connected monitors laid out as one desktop, rearranged by
//! drag, with a mode, refresh rate and scale each and one primary; what the page saves; and the
//! revert countdown after an arrangement is applied.
//!
//! Positions and sizes are logical pixels of the desktop, as the compositor places outputs
//! (COMP-015); modes are physical pixels, refresh rates millihertz.

use std::time::{Duration, Instant};

use stormdesk_proto::displays::{Arrangement, MonitorName, Placement, Rotation};

/// The scales the page offers.
pub const SCALES: &[f64] = &[1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// How long an applied arrangement waits to be kept before it is reverted (SET-006).
pub const REVERT_AFTER: Duration = Duration::from_secs(15);

/// How close, in logical pixels, a dropped monitor's edge must come to a neighbour's to line up
/// with it.
pub const ALIGN_WITHIN: i32 = 48;

/// A mode a monitor offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    /// Millihertz.
    pub refresh: i32,
}

impl Mode {
    /// The refresh rate in hertz, its trailing zeros left out.
    fn hertz(&self) -> String {
        let hz = format!("{:.2}", f64::from(self.refresh) / 1000.0);
        hz.trim_end_matches('0').trim_end_matches('.').into()
    }

    /// How a command writes it: `2560x1440@143.86` (SET-014).
    pub fn name(&self) -> String {
        format!("{}x{}@{}", self.width, self.height, self.hertz())
    }

    /// How the page shows it: `2560 × 1440 @ 143.86 Hz`, the rate's trailing zeros left out.
    pub fn label(&self) -> String {
        format!("{} × {} @ {} Hz", self.width, self.height, self.hertz())
    }
}

/// One connected monitor on the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    pub connector: String,
    /// Make, model and serial (`stormdesk_proto::displays::identity`); may be empty.
    pub identity: String,
    pub modes: Vec<Mode>,
    pub mode: Mode,
    /// The top left in the desktop.
    pub position: (i32, i32),
    pub scale: f64,
    pub rotation: Rotation,
    pub primary: bool,
}

/// A rectangle in the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    /// Whether the two share a length of edge (touching, not overlapping).
    fn shares_edge(&self, o: &Rect) -> bool {
        let across_x = self.x < o.x + o.w && o.x < self.x + self.w;
        let across_y = self.y < o.y + o.h && o.y < self.y + self.h;
        ((self.x + self.w == o.x || o.x + o.w == self.x) && across_y)
            || ((self.y + self.h == o.y || o.y + o.h == self.y) && across_x)
    }
}

impl Display {
    /// Its size in the desktop: the mode, turned, at the scale, rounded up as the compositor rounds.
    pub fn size(&self) -> (i32, i32) {
        let s = if self.scale > 0.0 { self.scale } else { 1.0 };
        let (width, height) = self.rotation.turned((self.mode.width, self.mode.height));
        (
            (f64::from(width) / s).ceil() as i32,
            (f64::from(height) / s).ceil() as i32,
        )
    }

    /// The mode it offers that `text` names: `1920x1080`, which is the fastest of that size, or
    /// `1920x1080@60`, the nearest within half a hertz.
    pub fn mode_called(&self, text: &str) -> Option<Mode> {
        let (size, rate) = match text.split_once('@') {
            Some((size, rate)) => (size, Some(rate.parse::<f64>().ok()? * 1000.0)),
            None => (text, None),
        };
        let (width, height) = size.split_once('x')?;
        let size: (i32, i32) = (width.parse().ok()?, height.parse().ok()?);
        let of_size = self
            .modes
            .iter()
            .filter(|m| (m.width, m.height) == size)
            .copied();
        match rate {
            None => of_size.max_by_key(|m| m.refresh),
            Some(rate) => {
                let off = |m: &Mode| (f64::from(m.refresh) - rate).abs();
                of_size
                    .filter(|m| off(m) <= 500.0)
                    .min_by(|a, b| off(a).total_cmp(&off(b)))
            }
        }
    }

    pub fn rect(&self) -> Rect {
        let (w, h) = self.size();
        Rect {
            x: self.position.0,
            y: self.position.1,
            w,
            h,
        }
    }

    fn placement(&self) -> Placement {
        let by_identity = !self.identity.is_empty();
        Placement {
            identity: by_identity.then(|| self.identity.clone()),
            connector: (!by_identity).then(|| self.connector.clone()),
            x: self.position.0,
            y: self.position.1,
            scale: Some(self.scale),
            width: Some(self.mode.width),
            height: Some(self.mode.height),
            refresh: Some(self.mode.refresh),
            rotation: self.rotation,
            primary: self.primary,
        }
    }
}

/// The monitors as the page arranges them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    pub displays: Vec<Display>,
}

impl Layout {
    /// The monitors as the compositor reports them, with the primary the saved arrangements
    /// give: the first of `saved` (the user's, then the administrator's) that places exactly
    /// these monitors, else the first monitor.
    pub fn new(mut displays: Vec<Display>, saved: &[&[Arrangement]]) -> Self {
        let names: Vec<MonitorName<'_>> = displays
            .iter()
            .map(|d| MonitorName {
                identity: &d.identity,
                connector: &d.connector,
            })
            .collect();
        let marked: Option<Vec<bool>> = saved.iter().find_map(|arrangements| {
            stormdesk_proto::displays::find(arrangements, &names)
                .map(|p| p.iter().map(|p| p.primary).collect())
        });
        let primary = marked.and_then(|m| m.iter().position(|p| *p)).unwrap_or(0);
        for (i, d) in displays.iter_mut().enumerate() {
            d.primary = i == primary;
        }
        Self { displays }
    }

    /// The area all the monitors cover.
    pub fn bounds(&self) -> Rect {
        let rects: Vec<Rect> = self.displays.iter().map(Display::rect).collect();
        let Some(first) = rects.first() else {
            return Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            };
        };
        let (mut x0, mut y0, mut x1, mut y1) =
            (first.x, first.y, first.x + first.w, first.y + first.h);
        for r in &rects {
            x0 = x0.min(r.x);
            y0 = y0.min(r.y);
            x1 = x1.max(r.x + r.w);
            y1 = y1.max(r.y + r.h);
        }
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    /// Monitor `i` was dropped with its top left at `to`. It goes to the nearest place where it
    /// touches another monitor along an edge without overlapping any, lined up with that
    /// neighbour's edge when within [`ALIGN_WITHIN`]. A drop that would leave the monitors not
    /// one connected desktop is refused: nothing moves. Returns whether it moved.
    pub fn drop_at(&mut self, i: usize, to: (i32, i32)) -> bool {
        let Some(d) = self.displays.get(i) else {
            return false;
        };
        if self.displays.len() == 1 {
            return false;
        }
        let (w, h) = d.size();
        let others: Vec<Rect> = self
            .displays
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, d)| d.rect())
            .collect();
        let mut candidates = Vec::new();
        for o in &others {
            let y = along(to.1, o.y, o.h, h);
            let x = along(to.0, o.x, o.w, w);
            candidates.push((o.x - w, y));
            candidates.push((o.x + o.w, y));
            candidates.push((x, o.y - h));
            candidates.push((x, o.y + o.h));
        }
        let distance = |p: &(i32, i32)| {
            let (dx, dy) = (i64::from(p.0 - to.0), i64::from(p.1 - to.1));
            dx * dx + dy * dy
        };
        candidates.sort_by_key(distance);
        let before = self.displays[i].position;
        for c in candidates {
            let r = Rect {
                x: c.0,
                y: c.1,
                w,
                h,
            };
            if others.iter().any(|o| r.overlaps(o)) {
                continue;
            }
            self.displays[i].position = c;
            if self.connected() {
                return c != before;
            }
        }
        self.displays[i].position = before;
        false
    }

    /// Whether every monitor can be reached from every other across shared edges.
    pub fn connected(&self) -> bool {
        let rects: Vec<Rect> = self.displays.iter().map(Display::rect).collect();
        if rects.is_empty() {
            return true;
        }
        let mut seen = vec![false; rects.len()];
        let mut stack = vec![0];
        seen[0] = true;
        while let Some(a) = stack.pop() {
            for (b, r) in rects.iter().enumerate() {
                if !seen[b] && rects[a].shares_edge(r) {
                    seen[b] = true;
                    stack.push(b);
                }
            }
        }
        seen.iter().all(|s| *s)
            && !rects
                .iter()
                .enumerate()
                .any(|(a, r)| rects[a + 1..].iter().any(|o| r.overlaps(o)))
    }

    /// Give monitor `i` mode `mode` (one it offers); the others move out of its way.
    pub fn set_mode(&mut self, i: usize, mode: Mode) -> bool {
        match self.displays.get_mut(i) {
            Some(d) if d.modes.contains(&mode) => {
                d.mode = mode;
                self.settle(i);
                true
            }
            _ => false,
        }
    }

    /// Give monitor `i` scale `scale`; the others move out of its way.
    pub fn set_scale(&mut self, i: usize, scale: f64) -> bool {
        match self.displays.get_mut(i) {
            Some(d) if scale.is_finite() && scale > 0.0 => {
                d.scale = scale;
                self.settle(i);
                true
            }
            _ => false,
        }
    }

    /// Turn the picture of monitor `i` (COMP-029); the others move out of its way.
    pub fn set_rotation(&mut self, i: usize, rotation: Rotation) -> bool {
        let Some(d) = self.displays.get_mut(i) else {
            return false;
        };
        d.rotation = rotation;
        self.settle(i);
        true
    }

    /// Make monitor `i` the primary, the one that holds the panel and new windows first.
    pub fn set_primary(&mut self, i: usize) -> bool {
        if i >= self.displays.len() {
            return false;
        }
        for (j, d) in self.displays.iter_mut().enumerate() {
            d.primary = j == i;
        }
        true
    }

    /// After monitor `i` changed size: put each monitor that no longer touches as it did back
    /// against its nearest neighbour, in order.
    fn settle(&mut self, i: usize) {
        if self.connected() {
            return;
        }
        for j in (0..self.displays.len()).filter(|j| *j != i) {
            let p = self.displays[j].position;
            self.drop_at(j, p);
            if self.connected() {
                return;
            }
        }
    }

    /// The arrangement to save and apply.
    pub fn arrangement(&self) -> Arrangement {
        Arrangement {
            monitor: self.displays.iter().map(Display::placement).collect(),
        }
    }
}

/// Where along a neighbour's edge (from `start`, `len` long) a side `size` long goes when wanted
/// at `want`: lined up with either end when within [`ALIGN_WITHIN`], else as wanted, kept so
/// that the two still share some edge.
fn along(want: i32, start: i32, len: i32, size: i32) -> i32 {
    if (want - start).abs() <= ALIGN_WITHIN {
        return start;
    }
    let end_aligned = start + len - size;
    if (want - end_aligned).abs() <= ALIGN_WITHIN {
        return end_aligned;
    }
    want.clamp(start - size + 1, start + len - 1)
}

/// The countdown after an arrangement is applied: it is reverted unless kept within
/// [`REVERT_AFTER`] (or the time given).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Countdown {
    deadline: Instant,
}

impl Countdown {
    pub fn start(now: Instant, after: Duration) -> Self {
        Self {
            deadline: now + after,
        }
    }

    /// Whole seconds left, rounded up: what the dialog shows.
    pub fn seconds_left(&self, now: Instant) -> u64 {
        let left = self.deadline.saturating_duration_since(now);
        left.as_millis().div_ceil(1000) as u64
    }

    pub fn expired(&self, now: Instant) -> bool {
        now >= self.deadline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(connector: &str, mode: (i32, i32), at: (i32, i32), scale: f64) -> Display {
        let mode = Mode {
            width: mode.0,
            height: mode.1,
            refresh: 60_000,
        };
        Display {
            connector: connector.into(),
            identity: format!("Maker {connector}"),
            modes: vec![
                mode,
                Mode {
                    width: 1280,
                    height: 720,
                    refresh: 60_000,
                },
            ],
            mode,
            position: at,
            scale,
            rotation: Rotation::Normal,
            primary: false,
        }
    }

    fn two() -> Layout {
        Layout::new(
            vec![
                display("A", (1920, 1080), (0, 0), 1.0),
                display("B", (2560, 1440), (1920, 0), 1.0),
            ],
            &[],
        )
    }

    #[test]
    fn mode_labels() {
        let m = Mode {
            width: 2560,
            height: 1440,
            refresh: 143_856,
        };
        assert_eq!(m.label(), "2560 × 1440 @ 143.86 Hz");
        let m = Mode {
            width: 1920,
            height: 1080,
            refresh: 60_000,
        };
        assert_eq!(m.label(), "1920 × 1080 @ 60 Hz");
        assert_eq!(m.name(), "1920x1080@60");
    }

    /// SET-014: a mode by its size, and by its rate where there are more.
    #[test]
    fn a_mode_is_found_by_its_name() {
        let mut d = display("A", (1920, 1080), (0, 0), 1.0);
        let mode = |refresh| Mode {
            width: 1920,
            height: 1080,
            refresh,
        };
        d.modes = vec![mode(59_940), mode(60_000), mode(143_856)];
        assert_eq!(d.mode_called("1920x1080"), Some(mode(143_856)));
        assert_eq!(d.mode_called("1920x1080@60"), Some(mode(60_000)));
        assert_eq!(d.mode_called("1920x1080@59.94"), Some(mode(59_940)));
        assert_eq!(d.mode_called("1920x1080@75"), None);
        assert_eq!(d.mode_called("1920x1080@NaN"), None);
        assert_eq!(d.mode_called("1280x720"), None);
        assert_eq!(d.mode_called("large"), None);
    }

    /// SET-006: a monitor dragged below another snaps against its bottom edge, lined up with its
    /// left edge when dropped near it.
    #[test]
    fn a_dropped_monitor_snaps_to_a_neighbours_edge() {
        let mut l = two();
        assert!(l.drop_at(1, (30, 1200)));
        assert_eq!(l.displays[1].position, (0, 1080));
        // Dropped far from an end: kept where it was wanted along the edge.
        assert!(l.drop_at(1, (500, 1100)));
        assert_eq!(l.displays[1].position, (500, 1080));
        // Dropped near the other's left side, tops nearly level: lined up with its top.
        assert!(l.drop_at(1, (-2400, 30)));
        assert_eq!(l.displays[1].position, (-2560, 0));
        assert!(l.connected());
    }

    #[test]
    fn a_drop_that_would_split_the_desktop_is_refused() {
        let mut l = Layout::new(
            vec![
                display("A", (1920, 1080), (0, 0), 1.0),
                display("B", (1920, 1080), (1920, 0), 1.0),
                display("C", (1920, 1080), (3840, 0), 1.0),
            ],
            &[],
        );
        // B is the only link between A and C; moving it below A would cut C off, so it goes to
        // the nearest place that keeps them together.
        assert!(l.drop_at(1, (0, 1080)));
        assert!(l.connected(), "{:?}", l.displays);
        let one = Layout::new(vec![display("A", (1920, 1080), (0, 0), 1.0)], &[]);
        assert!(!one.clone().drop_at(0, (100, 100)));
    }

    /// COMP-029: a turned monitor is as wide as it was high, and its neighbour stays beside it.
    #[test]
    fn a_turned_monitor_takes_its_turned_size() {
        let mut l = two();
        assert!(l.set_rotation(0, Rotation::Left));
        assert_eq!(l.displays[0].size(), (1080, 1920));
        assert_eq!(l.displays[0].placement().rotation, Rotation::Left);
        assert!(l.displays[0].rect().shares_edge(&l.displays[1].rect()));
        assert!(!l.set_rotation(2, Rotation::Left));
    }

    #[test]
    fn a_larger_scale_shrinks_a_monitor_and_its_neighbours_stay_attached() {
        let mut l = two();
        assert!(l.set_scale(0, 2.0));
        assert_eq!(l.displays[0].size(), (960, 540));
        assert!(l.connected(), "{:?}", l.displays);
        assert!(l.set_mode(
            1,
            Mode {
                width: 1280,
                height: 720,
                refresh: 60_000
            }
        ));
        assert!(!l.set_mode(
            1,
            Mode {
                width: 7,
                height: 7,
                refresh: 1
            }
        ));
        assert!(l.connected());
    }

    #[test]
    fn the_primary_comes_from_the_saved_arrangement_and_can_be_moved() {
        let saved = vec![Arrangement {
            monitor: vec![
                Placement {
                    identity: Some("Maker A".into()),
                    ..Placement::default()
                },
                Placement {
                    identity: Some("Maker B".into()),
                    primary: true,
                    ..Placement::default()
                },
            ],
        }];
        let l = Layout::new(two().displays, &[&saved]);
        assert!(!l.displays[0].primary && l.displays[1].primary);
        let mut l = two();
        assert!(l.displays[0].primary, "the first, where nothing is saved");
        l.set_primary(1);
        let a = l.arrangement();
        assert_eq!(a.monitor[1].identity.as_deref(), Some("Maker B"));
        assert!(a.monitor[1].primary && !a.monitor[0].primary);
        assert_eq!((a.monitor[1].x, a.monitor[1].width), (1920, Some(2560)));
    }

    #[test]
    fn the_countdown_shows_whole_seconds_and_expires() {
        let t = Instant::now();
        let c = Countdown::start(t, REVERT_AFTER);
        assert_eq!(c.seconds_left(t), 15);
        assert_eq!(c.seconds_left(t + Duration::from_millis(14_100)), 1);
        assert!(!c.expired(t + Duration::from_millis(14_999)));
        assert!(c.expired(t + REVERT_AFTER));
        assert_eq!(c.seconds_left(t + Duration::from_secs(20)), 0);
    }
}
