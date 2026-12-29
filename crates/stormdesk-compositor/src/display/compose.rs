//! The scene drawn with the CPU: [`Canvas`] holds an output's pixels and redraws what changed.
//!
//! A large change is drawn in bands of rows by every processor at once. Rows are blended a block at
//! a time by loops without branches, which the compiler makes SIMD instructions of.
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use smithay::backend::renderer::utils::{Buffer, CommitCounter, RendererSurfaceStateUserData};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Transform};
use smithay::wayland::compositor::{SurfaceData, TraversalAction, with_surface_tree_downward};
use stormdesk_theme::{MOTION_MS, Shadow, Variant};

use crate::arrangement::Rotation;
use crate::backend::shm;
use crate::decoration::TITLE_BAR;
use crate::policy::Rect;
use crate::render::{Artwork, Picture};
use crate::scene::{Animated, SceneItem};
use crate::state::State;

/// A part of an output, in its pixels.
pub type Area = Rectangle<i32, Physical>;

/// A pixel: blue, green, red and alpha, premultiplied.
type Texel = [u8; 4];

/// What an output shows where nothing is drawn: the screenshots' colour.
pub const EMPTY: u32 = 0xff20_2020;

/// More changed areas than this are taken as one around them all.
const MOST_AREAS: usize = 16;

/// COMP-013: how long a window or a menu takes to come or go.
const FADE: Duration = Duration::from_millis(MOTION_MS[1] as u64);

/// How many rows a processor draws at a time.
const BAND: usize = 32;

/// Changes of fewer pixels than this are drawn by one processor: waking the others takes longer.
const FEW: i64 = 1 << 16;

fn pixels_in(areas: &[Area]) -> i64 {
    areas
        .iter()
        .map(|a| i64::from(a.size.w) * i64::from(a.size.h))
        .sum()
}

/// Add `more` to the areas in `areas`.
pub(crate) fn gather(areas: &mut Vec<Area>, more: &[Area]) {
    for a in more {
        if !areas.iter().any(|b| b.contains_rect(*a)) {
            areas.retain(|b| !a.contains_rect(*b));
            areas.push(*a);
        }
    }
    if areas.len() > MOST_AREAS
        && let Some(all) = areas.iter().copied().reduce(Rectangle::merge)
    {
        *areas = vec![all];
    }
}

/// An output's pixels.
#[derive(Debug)]
pub struct Canvas {
    size: (i32, i32),
    texels: Vec<Texel>,
    /// What it shows, front to back; `None` before the first drawing.
    shown: Option<Vec<Mark>>,
    /// The windows and menus on it; `None` before the first drawing.
    there: Option<HashMap<Animated, Area>>,
    /// Where the pointer's cursor is.
    pointer: Option<Area>,
    fade: Option<Fade>,
}

/// A part of the output on its way from what it showed to what the canvas holds (COMP-013). Fading
/// from the old picture of a place to the new one is what a window that comes or goes does, and it
/// needs nothing of a window that is gone.
#[derive(Debug)]
struct Fade {
    area: Area,
    /// The pixels of `area` when it began.
    from: Vec<Texel>,
    since: Instant,
    /// How much of the new shows, in 256ths.
    part: u32,
    /// The cursor, then and now, which does not fade.
    sharp: [Option<Area>; 2],
}

impl Fade {
    /// How much of the new shows at `now`; `None` once that is all.
    fn part_at(&self, now: Instant) -> Option<u32> {
        let done = now.saturating_duration_since(self.since).as_secs_f64() / FADE.as_secs_f64();
        // Fast at first, then slower.
        (done < 1.0).then(|| (256.0 * (1.0 - (1.0 - done).powi(2))) as u32)
    }
}

/// What an item is, from one frame to the next.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Id {
    Surface(ObjectId),
    Title(u64),
    Shadow(u64),
    Sign,
    Ring,
    Background,
    Cursor,
    #[cfg(test)]
    Test(u8),
}

/// What an item's pixels are, to tell whether they changed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Content {
    Commit(CommitCounter),
    Picture(u64),
    Shadow(Shadow),
}

/// An item as it was drawn.
#[derive(Debug, Clone, PartialEq)]
struct Mark {
    id: Id,
    area: Area,
    map: Map,
    content: Content,
}

/// Where the pixels of an item come from: the place in its picture of the middle of the item's
/// first pixel, and how far that goes for each pixel to the right and down.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Map {
    origin: (f64, f64),
    right: (f64, f64),
    down: (f64, f64),
    /// The part of the picture it stays in: left, top, right, bottom.
    within: (f64, f64, f64, f64),
}

/// Something to draw.
#[derive(Debug)]
struct Item {
    mark: Mark,
    source: Source,
    /// The parts that hide what is below.
    opaque: Vec<Area>,
    /// What changed where only the content did.
    damage: Vec<Area>,
}

#[derive(Debug)]
enum Source {
    Client(Buffer),
    Picture(Arc<Picture>),
    Shadow(Shade),
}

/// The shadow of a window. A blurred rectangle's darkness is that of its column times that of its
/// row.
#[derive(Debug)]
struct Shade {
    /// 65535 where the column has all of it.
    across: Vec<u16>,
    /// 256 for each step of alpha.
    down: Vec<u16>,
    /// The window's content, behind which there is none.
    hole: Area,
}

/// The pixels an item is drawn from.
#[derive(Debug, Clone, Copy)]
struct Pixels<'a> {
    bytes: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
    /// The alpha says nothing: every pixel is opaque.
    solid: bool,
}

impl<'a> Pixels<'a> {
    fn row(&self, y: usize) -> &'a [Texel] {
        let start = y.saturating_mul(self.stride);
        self.bytes
            .get(start..start.saturating_add(self.width * 4))
            .filter(|_| y < self.height)
            .map_or(&[], |r| r.as_chunks().0)
    }

    fn value(&self, texel: Texel) -> u32 {
        let v = u32::from_le_bytes(texel);
        if self.solid { v | 0xff00_0000 } else { v }
    }
}

impl Canvas {
    /// For an output of `size` pixels.
    pub fn new(size: (i32, i32)) -> Self {
        let size = (size.0.max(1), size.1.max(1));
        Self {
            size,
            texels: vec![EMPTY.to_le_bytes(); size.0 as usize * size.1 as usize],
            shown: None,
            there: None,
            pointer: None,
            fade: None,
        }
    }

    /// Whether something is fading: it is to be drawn again at the next frame.
    pub(crate) fn is_fading(&self) -> bool {
        self.fade.is_some()
    }

    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// The pixel at (`x`, `y`), as `0xAARRGGBB`, once nothing fades.
    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        let (w, h) = self.size;
        ((0..w).contains(&x) && (0..h).contains(&y))
            .then(|| u32::from_le_bytes(self.texels[(y * w + x) as usize]))
    }

    /// Make it what the output called `name` shows. The parts that changed.
    pub fn draw(&mut self, art: &mut Artwork, state: &State, name: &str) -> Vec<Area> {
        let Some(output) = state.output_named(name) else {
            return self.paint(Vec::new());
        };
        let scale = output.current_scale().fractional_scale();
        self.draw_for(art, state, (name, name), scale)
    }

    /// Make it what the first of two monitors shows, at `scale`, on the second (COMP-027). The parts
    /// that changed.
    pub(crate) fn draw_for(
        &mut self,
        art: &mut Artwork,
        state: &State,
        (name, on): (&str, &str),
        scale: f64,
    ) -> Vec<Area> {
        let (items, pointer) = self.items(art, state, (name, on), scale);
        let there = state
            .animated(name)
            .into_iter()
            .map(|(id, r)| (id, frame_area(r, scale)))
            .collect();
        self.show(items, there, pointer, state.motion(), Instant::now())
    }

    /// Make it `items`, with the windows and menus `there`, at `now`; where one came or went, what was
    /// shown fades if there is `motion`. The parts that changed.
    fn show(
        &mut self,
        items: Vec<Item>,
        there: HashMap<Animated, Area>,
        pointer: Option<Area>,
        motion: bool,
        now: Instant,
    ) -> Vec<Area> {
        let whole = self.whole();
        let came_or_went = self.there.as_ref().filter(|_| motion).and_then(|before| {
            let ids: HashSet<&Animated> = before.keys().chain(there.keys()).collect();
            ids.into_iter()
                .filter(|id| before.contains_key(id) != there.contains_key(id))
                .filter_map(|id| before.get(id).or_else(|| there.get(id)).copied())
                .reduce(Rectangle::merge)
                .and_then(|a| a.intersection(whole))
                .filter(|a| !a.is_empty())
        });
        let ended = if motion { None } else { self.fade.take() };
        let mut areas: Vec<Area> = ended.iter().map(|f| f.area).collect();
        if let Some(area) = came_or_went {
            // One that is under way goes on from where it is.
            let area = self.fade.as_ref().map_or(area, |f| f.area.merge(area));
            let mut from = vec![Texel::default(); pixels_in(&[area]) as usize];
            from.par_chunks_mut(area.size.w as usize)
                .zip(area.loc.y..area.loc.y + area.size.h)
                .with_min_len(BAND)
                .for_each(|(row, y)| self.show_row(area.loc.x, y, row));
            self.fade = Some(Fade {
                area,
                from,
                since: now,
                part: 0,
                sharp: [self.pointer, pointer],
            });
        }
        self.there = Some(there);
        self.pointer = pointer;
        let changed = self.paint(items);
        gather(&mut areas, &changed);
        if let Some(mut fade) = self.fade.take() {
            gather(&mut areas, &[fade.area]);
            if let Some(part) = fade.part_at(now) {
                fade.part = part;
                fade.sharp[1] = pointer;
                self.fade = Some(fade);
            }
        }
        areas
    }

    /// Put what the output shows from (`x`, `y`) to the right, all of it on the canvas, in `to`.
    fn show_row(&self, x: i32, y: i32, to: &mut [Texel]) {
        let start = y as usize * self.size.0 as usize + x as usize;
        let row = &self.texels[start..start + to.len()];
        to.copy_from_slice(row);
        let Some(fade) = &self.fade else {
            return;
        };
        let here = Area::new((x, y).into(), (to.len() as i32, 1).into());
        let part = |a: Area| {
            let a = a.intersection(here).filter(|a| !a.is_empty())?;
            let from = (a.loc.x - x) as usize;
            Some((a, from..from + a.size.w as usize))
        };
        let Some((a, columns)) = part(fade.area) else {
            return;
        };
        let line = (a.loc.y - fade.area.loc.y) as usize * fade.area.size.w as usize;
        let old = &fade.from[line + (a.loc.x - fade.area.loc.x) as usize..];
        for (to, old) in to[columns].iter_mut().zip(old) {
            let (old, new) = (u32::from_le_bytes(*old), u32::from_le_bytes(*to));
            *to = mix(old, new, fade.part).to_le_bytes();
        }
        for (_, columns) in fade.sharp.iter().flatten().filter_map(|a| part(*a)) {
            to[columns.clone()].copy_from_slice(&row[columns]);
        }
    }

    /// Copy `areas` to `memory`, whose rows are `pitch` bytes apart.
    pub(crate) fn copy(&self, areas: &[Area], memory: &mut [u8], pitch: usize) {
        let areas: Vec<Area> = areas
            .iter()
            .filter_map(|a| a.intersection(self.whole()))
            .collect();
        let copy = |(band, memory): (usize, &mut [u8])| {
            let first = band * BAND;
            for (y, to) in (first..).zip(memory.chunks_mut(pitch.max(1))) {
                for a in &areas {
                    let (x, top) = (a.loc.x as usize, a.loc.y as usize);
                    let (w, h) = (a.size.w as usize, a.size.h as usize);
                    if (top..top + h).contains(&y)
                        && let Some(to) = to.get_mut(x * 4..(x + w) * 4)
                    {
                        self.show_row(x as i32, y as i32, to.as_chunks_mut().0);
                    }
                }
            }
        };
        let bands = pitch.max(1) * BAND;
        if pixels_in(&areas) < FEW {
            memory.chunks_mut(bands).enumerate().for_each(copy);
        } else {
            memory.par_chunks_mut(bands).enumerate().for_each(copy);
        }
    }

    /// [`Self::copy`] to the memory of a monitor on which the picture is turned (COMP-029).
    pub(crate) fn copy_turned(
        &self,
        areas: &[Area],
        memory: &mut [u8],
        pitch: usize,
        rotation: Rotation,
    ) {
        let (w, h) = self.size;
        for a in areas.iter().filter_map(|a| a.intersection(self.whole())) {
            if a.is_empty() {
                continue;
            }
            let mut part = vec![Texel::default(); pixels_in(&[a]) as usize];
            let across = a.size.w as usize;
            part.par_chunks_mut(across)
                .zip(a.loc.y..a.loc.y + a.size.h)
                .with_min_len(BAND)
                .for_each(|(row, y)| self.show_row(a.loc.x, y, row));
            // Where it is on the monitor.
            let (left, top) = match rotation {
                Rotation::Normal => (a.loc.x, a.loc.y),
                Rotation::Left => (a.loc.y, w - a.loc.x - a.size.w),
                Rotation::UpsideDown => (w - a.loc.x - a.size.w, h - a.loc.y - a.size.h),
                Rotation::Right => (h - a.loc.y - a.size.h, a.loc.x),
            };
            let (wide, high) = rotation.turned((a.size.w as usize, a.size.h as usize));
            let left = left as usize * 4;
            memory
                .par_chunks_mut(pitch.max(1))
                .skip(top as usize)
                .take(high)
                .enumerate()
                .with_min_len(BAND)
                .for_each(|(y, row)| {
                    let Some(row) = row.get_mut(left..left + wide * 4) else {
                        return;
                    };
                    for (x, to) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let (px, py) = match rotation {
                            Rotation::Normal => (x, y),
                            Rotation::Left => (high - 1 - y, x),
                            Rotation::UpsideDown => (wide - 1 - x, high - 1 - y),
                            Rotation::Right => (y, wide - 1 - x),
                        };
                        *to = part[py * across + px];
                    }
                });
        }
    }

    fn whole(&self) -> Area {
        Rectangle::from_size(self.size.into())
    }

    /// What the output called `name` shows, front to back, for the monitor on `on`, and where the
    /// cursor is.
    fn items(
        &self,
        art: &mut Artwork,
        state: &State,
        (name, on): (&str, &str),
        scale: f64,
    ) -> (Vec<Item>, Option<Area>) {
        let before: HashMap<&Id, &Mark> = self.shown.iter().flatten().map(|m| (&m.id, m)).collect();
        let mut items: Vec<Item> = Vec::new();
        let mut pointer = None;
        for item in state.scene(name) {
            match item {
                SceneItem::Surface {
                    surface,
                    at,
                    cursor,
                } => {
                    let at = at.to_f64().to_physical(scale).to_i32_round::<i32>();
                    let first = items.len();
                    push_tree(&mut items, &before, &surface, at.to_f64(), scale);
                    if cursor {
                        let areas = items[first..].iter().map(|i| i.mark.area);
                        pointer = areas.reduce(Rectangle::merge);
                    }
                }
                SceneItem::Title { window, look, at } => {
                    if let Some(bar) = art.title(state, window, look, scale) {
                        items.push(picture(Id::Title(window), bar, at.to_f64(), scale));
                    }
                }
                SceneItem::Ring { at } => {
                    if let Some(p) = art.ring(scale) {
                        let half = f64::from(p.size().0) / 2.0;
                        let at = at - Point::from((half, half));
                        items.push(picture(Id::Ring, p, at, scale));
                    }
                }
                SceneItem::Sign { sign, at } => {
                    if let Some(p) = art.sign(state, sign, scale) {
                        items.push(picture(Id::Sign, p, at.to_f64(), scale));
                    }
                }
                SceneItem::Shadow {
                    window,
                    frame,
                    shadow,
                } => items.push(shade(window, frame, shadow, scale)),
                SceneItem::Background { dark } => {
                    if let Some(b) = art.background(on, dark, self.size) {
                        let mut item = picture(Id::Background, b, Point::default(), 1.0);
                        item.opaque.push(item.mark.area);
                        items.push(item);
                    }
                }
                SceneItem::Cursor { icon, at } => {
                    let (cursor, hotspot) = art.cursor(icon, state.cursor_size(), scale);
                    let item = picture(Id::Cursor, cursor, at - hotspot, scale);
                    pointer = Some(item.mark.area);
                    items.push(item);
                }
            }
        }
        (items, pointer)
    }

    /// Draw `items`, front to back, where they differ from what is shown.
    fn paint(&mut self, items: Vec<Item>) -> Vec<Area> {
        let whole = self.whole();
        let changed = match &self.shown {
            None => vec![whole],
            Some(before) => {
                let mut areas = Vec::new();
                let found: Vec<Area> = differences(before, &items)
                    .into_iter()
                    .filter_map(|a| a.intersection(whole))
                    .filter(|a| !a.is_empty())
                    .collect();
                gather(&mut areas, &found);
                areas
            }
        };
        // Nothing below something opaque shows.
        let parts: Vec<(Area, &[Item], bool)> = changed
            .iter()
            .map(|area| {
                let hides = |i: &Item| i.opaque.iter().any(|o| o.contains_rect(*area));
                match items.iter().position(hides) {
                    Some(i) => (*area, &items[..=i], false),
                    None => (*area, &items[..], true),
                }
            })
            .collect();
        let width = self.size.0;
        let draw = |(i, texels): (usize, &mut [Texel])| {
            let mut band = Band {
                width,
                top: (i * BAND) as i32,
                texels,
            };
            for &(area, items, bare) in &parts {
                let Some(area) = area.intersection(band.whole()) else {
                    continue;
                };
                if bare {
                    band.clear(area);
                }
                for item in items.iter().rev() {
                    band.put(item, area);
                }
            }
        };
        let rows = width as usize * BAND;
        if pixels_in(&changed) < FEW {
            self.texels.chunks_mut(rows).enumerate().for_each(draw);
        } else {
            self.texels.par_chunks_mut(rows).enumerate().for_each(draw);
        }
        self.shown = Some(items.into_iter().map(|i| i.mark).collect());
        changed
    }
}

/// Some rows of a canvas.
struct Band<'a> {
    width: i32,
    /// The first row.
    top: i32,
    texels: &'a mut [Texel],
}

impl Band<'_> {
    fn whole(&self) -> Area {
        let rows = self.texels.len() as i32 / self.width;
        Rectangle::new((0, self.top).into(), (self.width, rows).into())
    }

    fn clear(&mut self, area: Area) {
        for y in area.loc.y..area.loc.y + area.size.h {
            self.row(area, y).fill(EMPTY.to_le_bytes());
        }
    }

    /// The pixels of `area`, which is in the band, in row `y`.
    fn row(&mut self, area: Area, y: i32) -> &mut [Texel] {
        let start = (y - self.top) as usize * self.width as usize + area.loc.x as usize;
        &mut self.texels[start..start + area.size.w as usize]
    }

    /// Draw `item` in `area`.
    fn put(&mut self, item: &Item, area: Area) {
        let Some(area) = area.intersection(item.mark.area) else {
            return;
        };
        match &item.source {
            Source::Shadow(s) => self.shade(s, item.mark.area, area),
            Source::Picture(p) => {
                let (w, h) = p.pixels();
                let pixels = Pixels {
                    bytes: p.argb().as_flattened(),
                    width: w as usize,
                    height: h as usize,
                    stride: w as usize * 4,
                    solid: false,
                };
                self.sample(&item.mark, pixels, area);
            }
            Source::Client(buffer) => {
                shm::read_buffer(buffer, |v| {
                    let solid = match v.format {
                        Format::Argb8888 => false,
                        Format::Xrgb8888 => true,
                        // No other format is offered.
                        _ => return,
                    };
                    let size = |n: i32| usize::try_from(n).unwrap_or(0);
                    let pixels = Pixels {
                        bytes: v.bytes,
                        width: size(v.width),
                        height: size(v.height),
                        stride: size(v.stride),
                        solid,
                    };
                    self.sample(&item.mark, pixels, area);
                });
            }
        }
    }

    /// Draw `area` of the shadow `s`, which is at `at`.
    fn shade(&mut self, s: &Shade, at: Area, area: Area) {
        let (left, right) = (area.loc.x, area.loc.x + area.size.w);
        let hole = s.hole;
        for y in area.loc.y..area.loc.y + area.size.h {
            let down = s.down[(y - at.loc.y) as usize];
            let beside = (hole.loc.y..hole.loc.y + hole.size.h).contains(&y);
            let parts = if beside {
                let (from, to) = (hole.loc.x, hole.loc.x + hole.size.w);
                [(left, right.min(from)), (left.max(to), right)]
            } else {
                [(left, right), (right, right)]
            };
            for (from, to) in parts {
                if from < to {
                    let part = Rectangle::new((from, y).into(), (to - from, 1).into());
                    let across = &s.across[(from - at.loc.x) as usize..];
                    shade_row(self.row(part, y), across, down);
                }
            }
        }
    }

    /// Draw `area` of the item `mark` is of from its `pixels`.
    fn sample(&mut self, mark: &Mark, pixels: Pixels<'_>, area: Area) {
        let Mark { map, area: at, .. } = mark;
        let (dx, dy) = (area.loc.x - at.loc.x, area.loc.y - at.loc.y);
        if let Some((left, top)) = map.exact() {
            for y in 0..area.size.h {
                let from =
                    usize::try_from(top + i64::from(dy + y)).map_or(&[][..], |y| pixels.row(y));
                let skip = usize::try_from(left + i64::from(dx)).unwrap_or(usize::MAX);
                let from = from.get(skip..).unwrap_or(&[]);
                let to = self.row(area, area.loc.y + y);
                let n = to.len().min(from.len());
                if pixels.solid {
                    copy_solid(&mut to[..n], &from[..n]);
                } else {
                    over_row(&mut to[..n], &from[..n]);
                }
            }
            return;
        }
        let Some(edges) = map.edges(&pixels) else {
            return;
        };
        for y in 0..area.size.h {
            let (px, py) = (f64::from(dx), f64::from(dy + y));
            let mut u = fixed(map.origin.0 + map.right.0 * px + map.down.0 * py - 0.5);
            let mut v = fixed(map.origin.1 + map.right.1 * px + map.down.1 * py - 0.5);
            let (du, dv) = (fixed(map.right.0), fixed(map.right.1));
            if dv == 0 {
                let rows = pixels.around(v, edges);
                for to in self.row(area, area.loc.y + y) {
                    over(to, pixels.along(u, rows, edges));
                    u += du;
                }
                continue;
            }
            for to in self.row(area, area.loc.y + y) {
                over(to, pixels.between(u, v, edges));
                u += du;
                v += dv;
            }
        }
    }
}

/// Fixed-point numbers with 32 bits after the point.
fn fixed(v: f64) -> i64 {
    (v * (1u64 << 32) as f64) as i64
}

/// The first and last column and row that may be used.
type Edges = (i64, i64, i64, i64);

/// The rows above and below a place, and how far it is from one to the other in 256ths.
type Rows<'a> = (&'a [Texel], &'a [Texel], u32);

impl<'a> Pixels<'a> {
    /// The rows around `v`, in fixed point.
    fn around(&self, v: i64, (_, top, _, bottom): Edges) -> Rows<'a> {
        let row = |y: i64| self.row(y.clamp(top, bottom) as usize);
        let y = v >> 32;
        (row(y), row(y + 1), ((v >> 24) & 0xff) as u32)
    }

    /// The colour at `u` of these rows: [`Pixels::between`] for a picture that is not turned.
    fn along(&self, u: i64, (above, below, down): Rows<'_>, (left, _, right, _): Edges) -> u32 {
        let x = u >> 32;
        let (a, b) = (
            x.clamp(left, right) as usize,
            (x + 1).clamp(left, right) as usize,
        );
        let across = ((u >> 24) & 0xff) as u32;
        let at = |row: &[Texel], x: usize| row.get(x).map_or(0, |t| self.value(*t));
        mix(
            mix(at(above, a), at(above, b), across),
            mix(at(below, a), at(below, b), across),
            down,
        )
    }

    /// The colour at (`u`, `v`), in fixed point, between the middles of the four pixels around.
    fn between(&self, u: i64, v: i64, (left, top, right, bottom): Edges) -> u32 {
        let part = |v: i64| ((v >> 24) & 0xff) as u32;
        let (x, y) = (u >> 32, v >> 32);
        let at = |x: i64, y: i64| {
            let (x, y) = (x.clamp(left, right), y.clamp(top, bottom));
            // Both are 0 or more: the edges are.
            self.row(y as usize)
                .get(x as usize)
                .map_or(0, |t| self.value(*t))
        };
        let above = mix(at(x, y), at(x + 1, y), part(u));
        let below = mix(at(x, y + 1), at(x + 1, y + 1), part(u));
        mix(above, below, part(v))
    }
}

/// `a` to `b`, `part` 256ths of the way.
fn mix(a: u32, b: u32, part: u32) -> u32 {
    const HALF: u32 = 0x00ff_00ff;
    let blend = |a: u32, b: u32| (a & HALF) * (256 - part) + (b & HALF) * part;
    ((blend(a, b) >> 8) & HALF) | (blend(a >> 8, b >> 8) & !HALF)
}

/// Put a row of pixels that are all opaque, whatever their alpha says, over `to`.
fn copy_solid(to: &mut [Texel], from: &[Texel]) {
    for (to, from) in to.iter_mut().zip(from) {
        *to = [from[0], from[1], from[2], 0xff];
    }
}

/// Darken a row by a shadow (see [`Shade`]).
fn shade_row(to: &mut [Texel], across: &[u16], down: u16) {
    for (to, across) in to.iter_mut().zip(across) {
        // At most 65535 × 65280 and the half that rounds it, which is less than 2³².
        let alpha = ((u32::from(*across) * u32::from(down) + (1 << 23)) >> 24) as u16;
        let through = 255 - alpha;
        let fade = |v: u8| {
            // Divided by 255, rounded.
            let v = u16::from(v) * through + 128;
            ((v + (v >> 8)) >> 8) as u8
        };
        let [b, g, r, a] = *to;
        *to = [fade(b), fade(g), fade(r), fade(a).wrapping_add(alpha as u8)];
    }
}

/// How dark each pixel of a line is that starts `reach` before an edge `length` long and ends as far
/// after it, blurred with deviation `sigma`: 0 to 1.
fn blurred(length: i32, reach: i32, sigma: f64) -> impl Iterator<Item = f64> {
    (-reach..length + reach).map(move |i| {
        let (before, after) = (f64::from(i) + 0.5, f64::from(length - i) - 0.5);
        if before.min(after) > f64::from(reach) {
            return 1.0;
        }
        (normal(before / sigma) + normal(after / sigma) - 1.0).clamp(0.0, 1.0)
    })
}

/// The part of a normal distribution below `z` (Abramowitz and Stegun, 26.2.17).
fn normal(z: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * z.abs());
    let sum = [
        1.330_274_429,
        -1.821_255_978,
        1.781_477_937,
        -0.356_563_782,
        0.319_381_530,
    ]
    .iter()
    .fold(0.0, |sum, c| (sum + c) * t);
    let above = (-z * z / 2.0).exp() / std::f64::consts::TAU.sqrt() * sum;
    if z < 0.0 { above } else { 1.0 - above }
}

/// Put a row of premultiplied pixels over `to`.
fn over_row(to: &mut [Texel], from: &[Texel]) {
    /// Whole blocks of a window are mostly opaque, or nothing.
    const BLOCK: usize = 16;
    let (blocks, rest) = from.as_chunks::<BLOCK>();
    let (to_blocks, to_rest) = to.as_chunks_mut::<BLOCK>();
    for (to, from) in to_blocks.iter_mut().zip(blocks) {
        let (all, any) = from.iter().fold((u32::MAX, 0), |(all, any), t| {
            let v = u32::from_le_bytes(*t);
            (all & v, any | v)
        });
        if all >> 24 == 0xff {
            *to = *from;
        } else if any != 0 {
            for (to, from) in to.iter_mut().zip(from) {
                let through = 255 - u16::from(from[3]);
                for (to, from) in to.iter_mut().zip(from) {
                    // Divided by 255, rounded.
                    let v = u16::from(*to) * through + 128;
                    *to = from.wrapping_add(((v + (v >> 8)) >> 8) as u8);
                }
            }
        }
    }
    for (to, from) in to_rest.iter_mut().zip(rest) {
        over(to, u32::from_le_bytes(*from));
    }
}

/// Put `from` over `to`.
fn over(to: &mut Texel, from: u32) {
    const HALF: u32 = 0x00ff_00ff;
    let through = 255 - (from >> 24);
    let result = match (through, from) {
        (0, _) => from,
        (_, 0) => return,
        _ => {
            let under = u32::from_le_bytes(*to);
            // Divided by 255, rounded.
            let fade = |v: u32| {
                let v = (v & HALF) * through + 0x0080_0080;
                ((v + ((v >> 8) & HALF)) >> 8) & HALF
            };
            // Only a picture that is not premultiplied overflows, and it looks wrong anyway.
            from.wrapping_add(fade(under) | (fade(under >> 8) << 8))
        }
    };
    *to = result.to_le_bytes();
}

impl Map {
    /// Of an item that comes from no picture.
    const NONE: Self = Self {
        origin: (0.0, 0.0),
        right: (0.0, 0.0),
        down: (0.0, 0.0),
        within: (0.0, 0.0, 0.0, 0.0),
    };

    /// From an item `area` large to the part `src` of a surface, given in the surface's own
    /// coordinates, whose buffer is `scale` as large and turned by `transform`. `surface` is the
    /// size of the whole surface.
    fn new(
        area: Area,
        src: Rectangle<f64, Logical>,
        scale: i32,
        transform: Transform,
        surface: (i32, i32),
    ) -> Self {
        let whole = smithay::utils::Size::<i32, Logical>::from(surface).to_f64();
        let to_buffer = |x: f64, y: f64| {
            let p = Point::<f64, Logical>::from((x, y));
            let p = p.to_buffer(f64::from(scale), transform, &whole);
            (p.x, p.y)
        };
        let step = (
            src.size.w / f64::from(area.size.w.max(1)),
            src.size.h / f64::from(area.size.h.max(1)),
        );
        let start = (src.loc.x + step.0 / 2.0, src.loc.y + step.1 / 2.0);
        let origin = to_buffer(start.0, start.1);
        let towards = |p: (f64, f64)| (p.0 - origin.0, p.1 - origin.1);
        let a = to_buffer(src.loc.x, src.loc.y);
        let b = to_buffer(src.loc.x + src.size.w, src.loc.y + src.size.h);
        Self {
            origin,
            right: towards(to_buffer(start.0 + step.0, start.1)),
            down: towards(to_buffer(start.0, start.1 + step.1)),
            within: (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)),
        }
    }

    /// Where each pixel of the item is one of the picture, unturned: the picture's column and row
    /// of the first.
    fn exact(&self) -> Option<(i64, i64)> {
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let unturned = near(self.right.0, 1.0)
            && near(self.right.1, 0.0)
            && near(self.down.0, 0.0)
            && near(self.down.1, 1.0);
        let whole = |v: f64| (v - 0.5 - (v - 0.5).round()).abs() < 1e-3;
        (unturned && whole(self.origin.0) && whole(self.origin.1)).then(|| {
            let first = |v: f64| (v - 0.5).round() as i64;
            (first(self.origin.0), first(self.origin.1))
        })
    }

    /// The columns and rows of `pixels` it may use; `None` where there are none.
    fn edges(&self, pixels: &Pixels<'_>) -> Option<Edges> {
        let (l, t, r, b) = self.within;
        let last = |v: f64, n: usize| (v.ceil() as i64).min(n as i64) - 1;
        let edges = (
            (l.floor() as i64).max(0),
            (t.floor() as i64).max(0),
            last(r, pixels.width),
            last(b, pixels.height),
        );
        (edges.0 <= edges.2 && edges.1 <= edges.3).then_some(edges)
    }

    /// The part of an item at `area` that `part` of its buffer (left, top, right, bottom) shows
    /// in.
    fn shows(&self, area: Area, part: (i32, i32, i32, i32)) -> Option<Area> {
        let det = self.right.0 * self.down.1 - self.down.0 * self.right.1;
        if det.abs() < 1e-9 {
            return Some(area);
        }
        // The item's pixel whose middle is at this place of the buffer.
        let back = |x: i32, y: i32| {
            let (x, y) = (f64::from(x) - self.origin.0, f64::from(y) - self.origin.1);
            (
                (x * self.down.1 - y * self.down.0) / det,
                (y * self.right.0 - x * self.right.1) / det,
            )
        };
        let (a, b) = (back(part.0, part.1), back(part.2, part.3));
        // Between pixels, each reaches as far as the middle of the next.
        let reach = if self.exact().is_some() {
            0.0
        } else {
            let far = |step: f64| 1.0 + step;
            let across = (self.down.1.abs() + self.down.0.abs()) / det.abs();
            let along = (self.right.0.abs() + self.right.1.abs()) / det.abs();
            far(across.max(along))
        };
        let first = |a: f64, b: f64| (a.min(b) - reach - 1e-3).ceil() as i32;
        let end = |a: f64, b: f64| (a.max(b) + reach - 1e-3).ceil() as i32;
        let from = Point::from((first(a.0, b.0), first(a.1, b.1)));
        let to = Point::from((end(a.0, b.0), end(a.1, b.1)));
        Rectangle::from_extremities(area.loc + from, area.loc + to).intersection(area)
    }
}

/// Where a window or menu at `r` shows, with the largest shadow there is.
fn frame_area(r: Rect, scale: f64) -> Area {
    let shadow = Variant::Light.shadow(3);
    let reach = i32::try_from(2 * shadow.blur + shadow.offset_y).unwrap_or(0);
    let px = |v: i32| f64::from(v) * scale;
    let (left, top) = (px(r.x - reach).floor(), px(r.y - reach).floor());
    let (right, bottom) = (px(r.x + r.w + reach).ceil(), px(r.y + r.h + reach).ceil());
    Rectangle::from_extremities((left as i32, top as i32), (right as i32, bottom as i32))
}

/// An item for the shadow of a window whose frame is `frame`.
fn shade(window: u64, frame: Rect, shadow: Shadow, scale: f64) -> Item {
    let px = |logical: i32| (f64::from(logical) * scale).round() as i32;
    let edges = |from: i32, size: i32| (px(from), px(from + size));
    let ((left, right), (top, bottom)) = (edges(frame.x, frame.w), edges(frame.y, frame.h));
    // A shadow's blur is twice its deviation; past three deviations nothing shows.
    let sigma = (f64::from(shadow.blur) / 2.0 * scale).max(0.1);
    let reach = (3.0 * sigma).ceil() as i32;
    let lower = (f64::from(shadow.offset_y) * scale).round() as i32;
    let (w, h) = ((right - left).max(0), (bottom - top).max(0));
    let bar = px(frame.y + TITLE_BAR).min(bottom);
    Item {
        mark: Mark {
            id: Id::Shadow(window),
            area: Rectangle::new(
                (left - reach, top + lower - reach).into(),
                (w + 2 * reach, h + 2 * reach).into(),
            ),
            map: Map::NONE,
            content: Content::Shadow(shadow),
        },
        source: Source::Shadow(Shade {
            across: blurred(w, reach, sigma)
                .map(|v| (v * 65535.0).round() as u16)
                .collect(),
            down: blurred(h, reach, sigma)
                .map(|v| (v * f64::from(shadow.alpha) * 256.0).round() as u16)
                .collect(),
            hole: Rectangle::new((left, bar).into(), (w, bottom - bar).into()),
        }),
        opaque: Vec::new(),
        damage: Vec::new(),
    }
}

/// An item for one of the compositor's pictures with its top left at `at`.
fn picture(id: Id, picture: Arc<Picture>, at: Point<f64, Logical>, scale: f64) -> Item {
    let size: smithay::utils::Size<i32, Logical> = picture.size().into();
    let area = Rectangle::new(
        at.to_physical(scale).to_i32_round(),
        size.to_f64().to_physical(scale).to_i32_round(),
    );
    let whole = smithay::utils::Size::<i32, Logical>::from(picture.pixels());
    Item {
        mark: Mark {
            id,
            area,
            map: Map::new(
                area,
                Rectangle::from_size(whole.to_f64()),
                1,
                Transform::Normal,
                picture.pixels(),
            ),
            content: Content::Picture(picture.serial()),
        },
        source: Source::Picture(picture),
        opaque: Vec::new(),
        damage: Vec::new(),
    }
}

/// Add `surface` and its subsurfaces, front to back, with its top left at `at`.
fn push_tree(
    items: &mut Vec<Item>,
    before: &HashMap<&Id, &Mark>,
    surface: &WlSurface,
    at: Point<f64, Physical>,
    scale: f64,
) {
    let place = |states: &SurfaceData, at: &Point<f64, Physical>| {
        let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
        let view = data.lock().ok()?.view()?;
        Some(*at + view.offset.to_f64().to_physical(scale))
    };
    with_surface_tree_downward(
        surface,
        at,
        |_, states, at| match place(states, at) {
            Some(at) => TraversalAction::DoChildren(at),
            None => TraversalAction::SkipChildren,
        },
        |surface, states, at| {
            if let Some(at) = place(states, at) {
                items.extend(client(before, surface, states, at, scale));
            }
        },
        |_, _, _| true,
    );
}

/// An item for one surface with its top left at `at`; `None` where it shows nothing.
fn client(
    before: &HashMap<&Id, &Mark>,
    surface: &WlSurface,
    states: &SurfaceData,
    at: Point<f64, Physical>,
    scale: f64,
) -> Option<Item> {
    let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
    let data = data.lock().ok()?;
    let (view, buffer, surface_size) = (data.view()?, data.buffer()?, data.buffer_size()?);
    let end = at + view.dst.to_f64().to_physical(scale).to_point();
    let area = Rectangle::from_extremities(at.to_i32_round::<i32>(), end.to_i32_round::<i32>());
    if area.is_empty() {
        return None;
    }
    let map = Map::new(
        area,
        view.src,
        data.buffer_scale(),
        data.buffer_transform(),
        (surface_size.w, surface_size.h),
    );
    let id = Id::Surface(surface.id());
    let seen = before.get(&id).and_then(|m| match m.content {
        Content::Commit(c) => Some(c),
        Content::Picture(_) | Content::Shadow(_) => None,
    });
    let damage = data
        .damage_since(seen)
        .into_iter()
        .filter_map(|d| {
            let (x, y) = (d.loc.x, d.loc.y);
            map.shows(area, (x, y, x + d.size.w, y + d.size.h))
        })
        .collect();
    let opaque = data
        .opaque_regions()
        .unwrap_or_default()
        .iter()
        .filter_map(|r| {
            if r.loc == Point::default() && r.size == view.dst {
                return Some(area);
            }
            // Only the pixels that are wholly in it.
            let far = (r.loc + r.size.to_point()).to_f64().to_physical(scale);
            let from = (at + r.loc.to_f64().to_physical(scale)).to_i32_ceil::<i32>();
            let to = (at + far).to_i32_floor::<i32>();
            (from.x < to.x && from.y < to.y).then(|| Rectangle::from_extremities(from, to))
        })
        .filter_map(|r| r.intersection(area))
        .collect();
    Some(Item {
        mark: Mark {
            id,
            area,
            map,
            content: Content::Commit(data.current_commit()),
        },
        source: Source::Client(buffer.clone()),
        opaque,
        damage,
    })
}

/// Where `after` looks different from `before`.
fn differences(before: &[Mark], after: &[Item]) -> Vec<Area> {
    let old: HashMap<&Id, &Mark> = before.iter().map(|m| (&m.id, m)).collect();
    let new: HashMap<&Id, &Item> = after.iter().map(|i| (&i.mark.id, i)).collect();
    // Things that are there before and after, but in another order, may cover each other
    // differently.
    let kept_before = before
        .iter()
        .map(|m| &m.id)
        .filter(|id| new.contains_key(id));
    let kept_after = after
        .iter()
        .map(|i| &i.mark.id)
        .filter(|id| old.contains_key(id));
    let same_order = kept_before.eq(kept_after);
    let mut areas: Vec<Area> = before
        .iter()
        .filter(|m| !new.contains_key(&m.id))
        .map(|m| m.area)
        .collect();
    for item in after {
        let mark = &item.mark;
        match old.get(&mark.id) {
            None => areas.push(mark.area),
            Some(was) if was.area != mark.area => areas.extend([was.area, mark.area]),
            Some(was) if !same_order || was.map != mark.map => areas.push(mark.area),
            Some(was) if was.content != mark.content => match mark.content {
                Content::Commit(_) => areas.extend(&item.damage),
                Content::Picture(_) | Content::Shadow(_) => areas.push(mark.area),
            },
            Some(_) => {}
        }
    }
    areas
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    const RED: u32 = 0xffff_0000;
    const BLUE: u32 = 0xff00_00ff;

    const SOFT: Shadow = Shadow {
        offset_y: 8,
        blur: 24,
        alpha: 0x80,
    };

    /// COMP-024: around the window, darkest below it, and not behind its content.
    #[test]
    fn a_shadow_is_soft_and_around_the_window() {
        let mut canvas = Canvas::new((400, 400));
        let white = art(1, &[0xffff_ffff]);
        let scene = |shadow| {
            vec![
                shade(1, Rect::new(100, 100, 200, 200), shadow, 1.0),
                at(1, &white, 0, 0, 400.0),
            ]
        };
        canvas.paint(scene(SOFT));
        let grey = |c: &Canvas, x, y| c.pixel(x, y).unwrap() & 0xff;
        assert_eq!(grey(&canvas, 200, 200), 0xff, "behind the content");
        assert_eq!(grey(&canvas, 200, 299), 0xff);
        assert_eq!(grey(&canvas, 10, 200), 0xff, "far away");
        assert!(grey(&canvas, 200, 125) < 0xa0, "behind the title bar");
        let below: Vec<u32> = (300..350).map(|y| grey(&canvas, 200, y)).collect();
        assert!(below.is_sorted(), "{below:?}");
        assert!(below[0] < 0xb0 && below[49] == 0xff, "{below:?}");
        assert!(grey(&canvas, 200, 305) < grey(&canvas, 200, 94), "offset");
        assert_eq!(grey(&canvas, 95, 200), grey(&canvas, 304, 200));
        assert_eq!(canvas.pixel(200, 320).unwrap() >> 24, 0xff, "still opaque");

        // Another shadow is drawn on the desktop again, not on the last one.
        assert!(canvas.paint(scene(SOFT)).is_empty());
        let flat = Shadow { alpha: 0, ..SOFT };
        assert_eq!(canvas.paint(scene(flat)).len(), 1);
        assert_eq!(grey(&canvas, 200, 310), 0xff);
    }

    /// COMP-013-a: what comes and what goes is seen half way, then all; the cursor is not faded, and
    /// with reduced motion nothing is.
    #[test]
    fn comp_013_a_windows_fade_in_and_out() {
        let window = art(4, &[0xffff_ffff; 16]);
        let scene = |there: bool| {
            let items = there.then(|| at(1, &window, 2, 2, 1.0));
            let there = there.then(|| (Animated::Window(1), area(2, 2, 4, 4)));
            (items.into_iter().collect(), there.into_iter().collect())
        };
        let mut canvas = Canvas::new((10, 10));
        let start = Instant::now();
        let at_ms = |ms| start + Duration::from_millis(ms);
        let mut show = |there, motion, now| {
            let (items, there) = scene(there);
            let areas = canvas.show(items, there, Some(area(5, 5, 1, 1)), motion, now);
            let grey = |x| {
                let mut p = [Texel::default()];
                canvas.show_row(x, x, &mut p);
                p[0][0]
            };
            (areas, grey(3), grey(5), canvas.is_fading())
        };
        let whole = [area(2, 2, 4, 4)];
        let desk = EMPTY.to_le_bytes()[0];
        // The first picture is there at once.
        assert!(!show(false, true, start).3);
        assert_eq!(show(true, true, start), (whole.to_vec(), desk, 0xff, true));
        let (areas, some, _, _) = show(true, true, at_ms(30));
        assert_eq!(areas, whole);
        let (_, more, _, _) = show(true, true, at_ms(90));
        assert!(desk < some && some < more && more < 0xff, "{some} {more}");
        assert_eq!(
            show(true, true, at_ms(150)),
            (whole.to_vec(), 0xff, 0xff, false)
        );
        assert!(show(true, true, at_ms(170)).0.is_empty());

        // It goes, and comes back before it is gone: from what is seen then.
        assert_eq!(show(false, true, at_ms(200)).1, 0xff);
        let (_, going, _, _) = show(false, true, at_ms(260));
        assert!(desk < going && going < 0xff, "{going}");
        let (_, back, _, _) = show(true, true, at_ms(260));
        assert!(back.abs_diff(going) <= 1, "{back} {going}");

        // Reduced motion ends it, and starts none.
        assert_eq!(
            show(true, false, at_ms(270)),
            (whole.to_vec(), 0xff, 0xff, false)
        );
        assert_eq!(
            show(false, false, at_ms(280)),
            (whole.to_vec(), desk, desk, false)
        );
    }

    fn area(x: i32, y: i32, w: i32, h: i32) -> Area {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// A picture of these colours, `w` to a row, shown as large as it is.
    fn art(w: i32, colours: &[u32]) -> Arc<Picture> {
        let h = colours.len() as i32 / w;
        let argb = colours.iter().map(|c| c.to_le_bytes()).collect();
        Arc::new(Picture::new(argb, (w, h), (w, h)).unwrap())
    }

    fn at(id: u8, p: &Arc<Picture>, x: i32, y: i32, scale: f64) -> Item {
        let at = Point::from((f64::from(x), f64::from(y)));
        picture(Id::Test(id), Arc::clone(p), at, scale)
    }

    #[test]
    fn the_first_drawing_is_of_everything_and_the_next_of_what_changed() {
        let mut canvas = Canvas::new((10, 10));
        let (red, blue) = (art(2, &[RED; 4]), art(2, &[BLUE; 4]));
        let first = canvas.paint(vec![at(1, &red, 1, 1, 1.0)]);
        assert_eq!(first, [area(0, 0, 10, 10)]);
        assert_eq!(canvas.pixel(1, 1), Some(RED));
        assert_eq!(canvas.pixel(3, 1), Some(EMPTY));
        assert!(canvas.paint(vec![at(1, &red, 1, 1, 1.0)]).is_empty());

        // Moved: where it was and where it is.
        let moved = canvas.paint(vec![at(1, &red, 5, 5, 1.0)]);
        assert_eq!(moved, [area(1, 1, 2, 2), area(5, 5, 2, 2)]);
        assert_eq!(canvas.pixel(1, 1), Some(EMPTY));
        assert_eq!(canvas.pixel(6, 6), Some(RED));

        // Another picture in its place.
        assert_eq!(
            canvas.paint(vec![at(1, &blue, 5, 5, 1.0)]),
            [area(5, 5, 2, 2)]
        );
        assert_eq!(canvas.pixel(5, 5), Some(BLUE));

        // Something in front, half over it, then below it.
        canvas.paint(vec![at(2, &red, 6, 5, 1.0), at(1, &blue, 5, 5, 1.0)]);
        assert_eq!(canvas.pixel(6, 5), Some(RED));
        canvas.paint(vec![at(1, &blue, 5, 5, 1.0), at(2, &red, 6, 5, 1.0)]);
        assert_eq!(canvas.pixel(6, 5), Some(BLUE));
        assert_eq!(canvas.pixel(7, 5), Some(RED));

        // Gone.
        canvas.paint(Vec::new());
        assert!((0..10).all(|i| canvas.pixel(i, 5) == Some(EMPTY)));
    }

    #[test]
    fn items_may_hang_over_the_edges() {
        let mut canvas = Canvas::new((4, 4));
        let p = art(3, &[1, 2, 3, 4, 5, 6, 7, 8, RED]);
        canvas.paint(vec![at(1, &p, -2, -2, 1.0)]);
        assert_eq!(canvas.pixel(0, 0), Some(RED));
        assert_eq!(canvas.pixel(1, 0), Some(EMPTY));
        canvas.paint(vec![at(1, &p, 3, 3, 1.0), at(2, &p, 9, 9, 1.0)]);
        assert_eq!(canvas.pixel(0, 0), Some(EMPTY));
    }

    #[test]
    fn half_through_is_half_of_each() {
        let mut to = 0xff00_00ffu32.to_le_bytes();
        over(&mut to, 0x8080_0000);
        assert_eq!(u32::from_le_bytes(to), 0xff80_007f);
        over(&mut to, 0);
        assert_eq!(u32::from_le_bytes(to), 0xff80_007f);
        over(&mut to, RED);
        assert_eq!(u32::from_le_bytes(to), RED);
        assert_eq!(mix(RED, BLUE, 0), RED);
        assert_eq!(mix(RED, BLUE, 128), 0xff7f_007f);
    }

    /// COMP-029: the picture is turned as a whole and in parts, and nothing else is written.
    #[test]
    fn comp_029_a_the_picture_is_turned() {
        // 3 wide and 2 high, each pixel another.
        let pixels: Vec<u32> = (0..6).map(|i| 0xff00_0000 | (i + 1)).collect();
        let mut canvas = Canvas::new((3, 2));
        for (to, p) in canvas.texels.iter_mut().zip(&pixels) {
            *to = p.to_le_bytes();
        }
        let copied = |areas: &[Area], rotation: Rotation| -> Vec<u32> {
            let (w, h) = rotation.turned((3usize, 2usize));
            // A pixel more in each row than is shown.
            let pitch = (w + 1) * 4;
            let mut memory = vec![0; pitch * h];
            canvas.copy_turned(areas, &mut memory, pitch, rotation);
            memory
                .chunks(pitch)
                .flat_map(|row| {
                    assert_eq!(row[w * 4..], [0; 4], "beside the picture");
                    row[..w * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|p| u32::from_le_bytes(*p) & 0xff)
                })
                .collect()
        };
        let whole = [area(0, 0, 3, 2)];
        assert_eq!(copied(&whole, Rotation::Normal), [1, 2, 3, 4, 5, 6]);
        assert_eq!(copied(&whole, Rotation::Left), [3, 6, 2, 5, 1, 4]);
        assert_eq!(copied(&whole, Rotation::UpsideDown), [6, 5, 4, 3, 2, 1]);
        assert_eq!(copied(&whole, Rotation::Right), [4, 1, 5, 2, 6, 3]);
        let part = [area(1, 1, 2, 1)];
        assert_eq!(copied(&part, Rotation::Left), [0, 6, 0, 5, 0, 0]);
        assert_eq!(copied(&part, Rotation::Right), [0, 0, 5, 0, 6, 0]);
        assert_eq!(copied(&part, Rotation::UpsideDown), [6, 5, 0, 0, 0, 0]);
    }

    #[test]
    fn a_picture_is_stretched_smoothly() {
        let mut canvas = Canvas::new((8, 4));
        canvas.paint(vec![at(1, &art(2, &[RED, BLUE]), 0, 0, 4.0)]);
        assert_eq!(canvas.pixel(0, 0), Some(RED), "its edge is not mixed");
        assert_eq!(canvas.pixel(7, 3), Some(BLUE));
        let red = |x| canvas.pixel(x, 1).unwrap() >> 16 & 0xff;
        assert!((1..8).all(|x| red(x) <= red(x - 1)));
        assert!(red(4) > 0 && red(4) < 0xff);
    }

    #[test]
    fn a_turned_buffer_is_turned_back() {
        // A surface 2 wide and 1 high, whose buffer is 1 wide and 2 high.
        let of = |transform, x: i32| {
            let map = Map::new(
                area(0, 0, 2, 1),
                Rectangle::from_size((2.0, 1.0).into()),
                1,
                transform,
                (2, 1),
            );
            let x = f64::from(x);
            (
                map.origin.0 + map.right.0 * x,
                map.origin.1 + map.right.1 * x,
            )
        };
        for transform in [Transform::_90, Transform::_270] {
            let (a, b) = (of(transform, 0), of(transform, 1));
            assert_eq!((a.0, b.0), (0.5, 0.5), "{transform:?}");
            assert_eq!((a.1 + b.1, (a.1 - b.1).abs()), (2.0, 1.0));
        }
        assert_eq!(of(Transform::_180, 0), (1.5, 0.5));
        assert_eq!(of(Transform::Normal, 1), (1.5, 0.5));
    }

    #[test]
    fn a_buffers_change_shows_where_it_is_drawn() {
        let map = |w: i32, scale| {
            let src = Rectangle::from_size((100.0, 100.0).into());
            Map::new(
                area(10, 20, w, w),
                src,
                scale,
                Transform::Normal,
                (100, 100),
            )
        };
        let whole = area(10, 20, 100, 100);
        assert_eq!(
            map(100, 1).shows(whole, (5, 6, 8, 9)),
            Some(area(15, 26, 3, 3)),
            "pixel for pixel"
        );
        // Twice as fine as the output: the pixels around it take part.
        let shown = map(100, 2).shows(whole, (20, 20, 22, 22)).unwrap();
        assert!(shown.contains_rect(area(20, 30, 1, 1)), "{shown:?}");
        assert!(shown.size.w <= 6, "{shown:?}");
        assert_eq!(map(100, 1).shows(whole, (0, 0, 100, 100)), Some(whole));
    }

    #[test]
    fn many_areas_become_one() {
        let mut areas = Vec::new();
        gather(&mut areas, &[area(0, 0, 4, 4), area(1, 1, 2, 2)]);
        assert_eq!(areas, [area(0, 0, 4, 4)]);
        let many: Vec<Area> = (0..20).map(|i| area(i * 10, 0, 1, 1)).collect();
        gather(&mut areas, &many);
        assert_eq!(areas, [area(0, 0, 191, 4)]);
    }

    #[test]
    fn copies_keep_to_their_rows() {
        let mut canvas = Canvas::new((2, 2));
        canvas.paint(vec![at(1, &art(1, &[RED]), 1, 1, 1.0)]);
        let mut memory = [0u8; 24];
        canvas.copy(&[area(1, 0, 5, 5)], &mut memory, 12);
        assert_eq!(memory[..4], [0; 4]);
        assert_eq!(memory[4..8], EMPTY.to_le_bytes());
        assert_eq!(memory[8..16], [0; 8]);
        assert_eq!(memory[16..20], RED.to_le_bytes());
        assert_eq!(memory[20..], [0; 4]);
    }

    #[test]
    fn a_row_is_blended_as_its_pixels_are() {
        // Every alpha, over different colours; the odd length leaves a rest.
        let from: Vec<Texel> = (0..=258u32)
            .map(|i| {
                let a = (i % 256) as u8;
                [a / 3, a / 2, a, a]
            })
            .collect();
        let under: Vec<Texel> = (0..from.len()).map(|i| [i as u8, 200, 9, 255]).collect();
        let mut row = under.clone();
        over_row(&mut row, &from);
        let mut each = under;
        for (to, from) in each.iter_mut().zip(&from) {
            over(to, u32::from_le_bytes(*from));
        }
        assert_eq!(row, each);
    }

    #[test]
    fn many_processors_draw_what_one_does() {
        // Large enough for all of them, with something across the edges of their bands.
        let glass = art(1, &[0x8000_4000]);
        let scene = || {
            vec![
                at(1, &glass, 0, 0, 300.0),
                at(2, &art(2, &[RED, BLUE, BLUE, RED]), 1, 1, 171.5),
                shade(1, Rect::new(30, 20, 500, 400), SOFT, 1.0),
            ]
        };
        let mut together = Canvas::new((640, 480));
        together.paint(scene());
        let mut alone = Canvas::new((640, 480));
        for (y, texels) in alone.texels.chunks_mut(640).enumerate() {
            let mut band = Band {
                width: 640,
                top: y as i32,
                texels,
            };
            let row = band.whole();
            for item in scene().iter().rev() {
                band.put(item, row);
            }
        }
        assert!(together.texels == alone.texels);
        assert_ne!(together.pixel(200, 200), together.pixel(600, 400));
    }

    /// Not a check: prints how long a 4K screen takes. `cargo test --release -p
    /// stormdesk-compositor --lib -- --ignored --nocapture speed`.
    #[test]
    #[ignore = "a measurement"]
    fn speed() {
        let (w, h) = (3840, 2160);
        let full = |colour: u32| art(w, &vec![colour; (w * h) as usize]);
        let (opaque, glass) = (full(BLUE), full(0x8040_2010));
        let half = art(w / 2, &vec![BLUE; (w * h / 4) as usize]);
        for (what, picture, scale) in [
            ("opaque", &opaque, 1.0),
            ("translucent", &glass, 1.0),
            ("stretched to twice its size", &half, 2.0),
        ] {
            let mut canvas = Canvas::new((w, h));
            let mut times: Vec<_> = (0..20)
                .map(|_| {
                    canvas.shown = None;
                    let start = std::time::Instant::now();
                    canvas.paint(vec![at(1, picture, 0, 0, scale)]);
                    start.elapsed()
                })
                .collect();
            times.sort();
            println!(
                "4K, {what}: {:?} ({} threads)",
                times[10],
                rayon::current_num_threads()
            );
        }

        // COMP-013: all of it fading, as a maximized window does, and then copied to a buffer.
        let whole = area(0, 0, w, h);
        // Written once before, as a display's buffers are.
        let mut memory = vec![1; (w * h * 4) as usize];
        let mut frame = |canvas: &mut Canvas, now| {
            let there = HashMap::from([(Animated::Window(1), whole)]);
            let start = Instant::now();
            let areas = canvas.show(vec![at(1, &opaque, 0, 0, 1.0)], there, None, true, now);
            canvas.copy(&areas, &mut memory, w as usize * 4);
            start.elapsed()
        };
        let mut canvas = Canvas::new((w, h));
        let began = Instant::now();
        canvas.show(Vec::new(), HashMap::new(), None, true, began);
        let first = frame(&mut canvas, began);
        let mut times: Vec<_> = (1..=20)
            .map(|i| frame(&mut canvas, began + FADE * i / 21))
            .collect();
        times.sort();
        println!("4K, fading: first {first:?}, then {:?}", times[10]);
    }
}
