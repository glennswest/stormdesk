//! THEME-006: stormdesk's own cursor theme, drawn here. Every cursor-shape-v1 name is a picture
//! made of simple shapes on a 32-unit grid, white with a black edge, rasterized with 4×4
//! supersampling at 24, 32 and 48 px and written as Xcursor files under
//! `assets/icons/stormdesk/cursors/`. `cargo xtask cursors` writes them; `cargo xtask
//! check-cursors` (part of `ci`) fails when the committed files differ from what this draws.

use std::f32::consts::PI;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The sizes each cursor is drawn at, in pixels.
const SIZES: [u32; 3] = [24, 32, 48];
/// The design grid: shapes are drawn in units of `size / GRID` pixels.
const GRID: f32 = 32.0;
/// Subsamples per pixel, each way.
const SS: usize = 4;
/// The black edge around the white shape, in grid units.
const EDGE: f32 = 1.25;

type Pt = (f32, f32);

/// A closed polygon in grid units.
#[derive(Debug, Clone)]
struct Poly(Vec<Pt>);

/// Add a shape to the picture, or cut it out of what is there.
#[derive(Debug, Clone)]
enum Op {
    Add(Poly),
    Cut(Poly),
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Poly {
    Poly(vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
}

/// A straight stroke from `a` to `b`, `w` wide, with square ends.
fn line(a: Pt, b: Pt, w: f32) -> Poly {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt().max(f32::EPSILON);
    let (nx, ny) = (-dy / len * w / 2.0, dx / len * w / 2.0);
    Poly(vec![
        (a.0 + nx, a.1 + ny),
        (b.0 + nx, b.1 + ny),
        (b.0 - nx, b.1 - ny),
        (a.0 - nx, a.1 - ny),
    ])
}

fn circle(c: Pt, r: f32) -> Poly {
    Poly(
        (0..32)
            .map(|i| {
                let t = i as f32 / 32.0 * 2.0 * PI;
                (c.0 + r * t.cos(), c.1 + r * t.sin())
            })
            .collect(),
    )
}

/// An arc stroke `w` wide around `c` at radius `r`, from angle `a0` to `a1` (radians, clockwise
/// on screen).
fn arc(c: Pt, r: f32, a0: f32, a1: f32, w: f32) -> Poly {
    let n = 16;
    let at = |i: usize, rr: f32| {
        let t = a0 + (a1 - a0) * i as f32 / n as f32;
        (c.0 + rr * t.cos(), c.1 + rr * t.sin())
    };
    let mut pts: Vec<Pt> = (0..=n).map(|i| at(i, r + w / 2.0)).collect();
    pts.extend((0..=n).rev().map(|i| at(i, r - w / 2.0)));
    Poly(pts)
}

/// A triangle arrowhead with its tip at `tip`, pointing along `dir`, `len` long and `w` wide.
fn head(tip: Pt, dir: Pt, len: f32, w: f32) -> Poly {
    let d = (dir.0 * dir.0 + dir.1 * dir.1).sqrt().max(f32::EPSILON);
    let (ux, uy) = (dir.0 / d, dir.1 / d);
    let base = (tip.0 - ux * len, tip.1 - uy * len);
    let (nx, ny) = (-uy * w / 2.0, ux * w / 2.0);
    Poly(vec![
        tip,
        (base.0 + nx, base.1 + ny),
        (base.0 - nx, base.1 - ny),
    ])
}

fn rotate(p: &Poly, about: Pt, angle: f32) -> Poly {
    let (s, c) = angle.sin_cos();
    Poly(
        p.0.iter()
            .map(|&(x, y)| {
                let (dx, dy) = (x - about.0, y - about.1);
                (about.0 + dx * c - dy * s, about.1 + dx * s + dy * c)
            })
            .collect(),
    )
}

const CENTRE: Pt = (16.0, 16.0);

/// The pointer arrow, tip at (3, 2).
fn arrow() -> Vec<Op> {
    vec![Op::Add(Poly(vec![
        (3.0, 2.0),
        (3.0, 22.0),
        (8.0, 17.5),
        (11.5, 25.5),
        (14.5, 24.2),
        (11.0, 16.5),
        (17.5, 16.0),
    ]))]
}

/// A line from the centre in both directions along `angle`, with heads at both ends.
fn double_arrow(angle: f32, half: f32) -> Vec<Op> {
    let (s, c) = angle.sin_cos();
    let a = (CENTRE.0 - c * half, CENTRE.1 - s * half);
    let b = (CENTRE.0 + c * half, CENTRE.1 + s * half);
    vec![
        Op::Add(line(
            (CENTRE.0 - c * (half - 5.0), CENTRE.1 - s * (half - 5.0)),
            (CENTRE.0 + c * (half - 5.0), CENTRE.1 + s * (half - 5.0)),
            2.5,
        )),
        Op::Add(head(b, (c, s), 6.5, 9.0)),
        Op::Add(head(a, (-c, -s), 6.5, 9.0)),
    ]
}

/// An arrow from the centre toward `angle`, with a bar across its tail: an edge resize.
fn edge_arrow(angle: f32) -> Vec<Op> {
    let (s, c) = angle.sin_cos();
    let tip = (CENTRE.0 + c * 12.0, CENTRE.1 + s * 12.0);
    let tail = (CENTRE.0 - c * 8.0, CENTRE.1 - s * 8.0);
    vec![
        Op::Add(line(tail, (tip.0 - c * 5.0, tip.1 - s * 5.0), 2.5)),
        Op::Add(head(tip, (c, s), 6.5, 9.0)),
        Op::Add(line(
            (tail.0 - s * 6.0, tail.1 + c * 6.0),
            (tail.0 + s * 6.0, tail.1 - c * 6.0),
            2.5,
        )),
    ]
}

/// Four arrows out from the centre.
fn four_way() -> Vec<Op> {
    let mut ops = double_arrow(0.0, 13.0);
    ops.extend(double_arrow(PI / 2.0, 13.0));
    ops
}

/// A small badge at the arrow's lower right: a filled square with `inside` cut out of it.
fn badge(inside: Vec<Poly>) -> Vec<Op> {
    let mut ops = vec![Op::Add(rect(17.0, 18.0, 29.0, 30.0))];
    ops.extend(inside.into_iter().map(Op::Cut));
    ops
}

/// A hand: a palm with `fingers` (x, top) of them standing up, `w` wide.
fn hand(fingers: &[(f32, f32)], w: f32, palm_top: f32) -> Vec<Op> {
    let mut ops = vec![
        Op::Add(rect(7.0, palm_top, 24.0, 26.0)),
        Op::Add(circle((10.5, 26.0), 3.5)),
        Op::Add(circle((20.5, 26.0), 3.5)),
        Op::Add(rect(10.5, 24.0, 20.5, 29.5)),
    ];
    for &(x, top) in fingers {
        ops.push(Op::Add(rect(x - w / 2.0, top, x + w / 2.0, palm_top + 1.0)));
        ops.push(Op::Add(circle((x, top), w / 2.0)));
    }
    ops
}

/// The picture for each cursor-shape-v1 name, with its hotspot in grid units.
fn designs() -> Vec<(&'static str, Vec<Op>, Pt)> {
    let tip = (3.0, 2.0);
    let centre = CENTRE;
    let with = |extra: Vec<Op>| {
        let mut ops = arrow();
        ops.extend(extra);
        ops
    };
    let ring = |c: Pt, r: f32, w: f32| {
        vec![
            Op::Add(circle(c, r + w / 2.0)),
            Op::Cut(circle(c, r - w / 2.0)),
        ]
    };
    let i_beam = |angle: f32| {
        [
            line((16.0, 5.0), (16.0, 27.0), 2.5),
            line((11.0, 5.0), (21.0, 5.0), 2.5),
            line((11.0, 27.0), (21.0, 27.0), 2.5),
        ]
        .iter()
        .map(|p| Op::Add(rotate(p, centre, angle)))
        .collect::<Vec<_>>()
    };
    let lens = |minus_only: bool| {
        let mut ops = ring((13.0, 13.0), 7.5, 3.0);
        ops.push(Op::Add(line((18.5, 18.5), (27.0, 27.0), 4.0)));
        ops.push(Op::Add(line((9.5, 13.0), (16.5, 13.0), 2.5)));
        if !minus_only {
            ops.push(Op::Add(line((13.0, 9.5), (13.0, 16.5), 2.5)));
        }
        ops
    };
    let slash_ring = |c: Pt, r: f32, w: f32| {
        let mut ops = ring(c, r, w);
        let d = r * std::f32::consts::FRAC_1_SQRT_2;
        ops.push(Op::Add(line((c.0 - d, c.1 - d), (c.0 + d, c.1 + d), w)));
        ops
    };
    let e = 0.0;
    let s = PI / 2.0;
    let w = PI;
    let n = -PI / 2.0;
    vec![
        ("default", arrow(), tip),
        (
            "context-menu",
            with(badge(vec![
                rect(19.0, 20.5, 27.0, 22.0),
                rect(19.0, 23.3, 27.0, 24.8),
                rect(19.0, 26.1, 27.0, 27.6),
            ])),
            tip,
        ),
        (
            "help",
            with(vec![
                Op::Add(arc((23.0, 19.5), 3.5, PI, 2.4 * PI, 2.5)),
                Op::Add(line((24.6, 22.6), (23.0, 25.0), 2.5)),
                Op::Add(circle((23.0, 28.5), 1.6)),
            ]),
            tip,
        ),
        (
            "pointer",
            hand(&[(11.0, 4.5)], 4.0, 14.0)
                .into_iter()
                .chain([Op::Add(rect(13.0, 12.0, 24.0, 15.0))])
                .collect(),
            (11.0, 2.5),
        ),
        (
            "progress",
            with(
                ring((24.0, 24.0), 4.5, 2.5)
                    .into_iter()
                    .chain([Op::Cut(rect(24.0, 18.0, 30.0, 24.0))])
                    .collect(),
            ),
            tip,
        ),
        (
            "wait",
            vec![
                Op::Add(rect(8.0, 3.0, 24.0, 6.0)),
                Op::Add(rect(8.0, 26.0, 24.0, 29.0)),
                Op::Add(Poly(vec![
                    (10.0, 6.0),
                    (22.0, 6.0),
                    (17.0, 16.0),
                    (22.0, 26.0),
                    (10.0, 26.0),
                    (15.0, 16.0),
                ])),
            ],
            centre,
        ),
        (
            "cell",
            vec![
                Op::Add(rect(12.5, 4.0, 19.5, 28.0)),
                Op::Add(rect(4.0, 12.5, 28.0, 19.5)),
            ],
            centre,
        ),
        (
            "crosshair",
            vec![
                Op::Add(line((16.0, 3.0), (16.0, 13.0), 2.0)),
                Op::Add(line((16.0, 19.0), (16.0, 29.0), 2.0)),
                Op::Add(line((3.0, 16.0), (13.0, 16.0), 2.0)),
                Op::Add(line((19.0, 16.0), (29.0, 16.0), 2.0)),
            ],
            centre,
        ),
        ("text", i_beam(0.0), centre),
        ("vertical-text", i_beam(PI / 2.0), centre),
        (
            "alias",
            with(badge(vec![
                line((20.5, 26.5), (25.0, 22.0), 1.8),
                head((26.5, 20.5), (1.0, -1.0), 3.5, 4.5),
            ])),
            tip,
        ),
        (
            "copy",
            with(badge(vec![
                rect(22.2, 19.8, 23.8, 28.2),
                rect(18.8, 23.2, 27.2, 24.8),
            ])),
            tip,
        ),
        ("move", four_way(), centre),
        ("no-drop", with(slash_ring((24.0, 24.0), 4.5, 2.2)), tip),
        ("not-allowed", slash_ring(centre, 10.0, 3.5), centre),
        (
            "grab",
            hand(
                &[(9.0, 9.0), (13.5, 6.0), (18.0, 6.0), (22.5, 9.0)],
                2.6,
                15.0,
            ),
            centre,
        ),
        (
            "grabbing",
            hand(
                &[(9.0, 13.0), (13.5, 12.0), (18.0, 12.0), (22.5, 13.0)],
                2.6,
                15.0,
            ),
            centre,
        ),
        ("e-resize", edge_arrow(e), centre),
        ("n-resize", edge_arrow(n), centre),
        ("ne-resize", edge_arrow(-PI / 4.0), centre),
        ("nw-resize", edge_arrow(-3.0 * PI / 4.0), centre),
        ("s-resize", edge_arrow(s), centre),
        ("se-resize", edge_arrow(PI / 4.0), centre),
        ("sw-resize", edge_arrow(3.0 * PI / 4.0), centre),
        ("w-resize", edge_arrow(w), centre),
        ("ew-resize", double_arrow(0.0, 13.0), centre),
        ("ns-resize", double_arrow(PI / 2.0, 13.0), centre),
        ("nesw-resize", double_arrow(-PI / 4.0, 12.0), centre),
        ("nwse-resize", double_arrow(PI / 4.0, 12.0), centre),
        (
            "col-resize",
            double_arrow(0.0, 14.0)
                .into_iter()
                .chain([
                    Op::Add(rect(13.0, 6.0, 14.6, 26.0)),
                    Op::Add(rect(17.4, 6.0, 19.0, 26.0)),
                ])
                .collect(),
            centre,
        ),
        (
            "row-resize",
            double_arrow(PI / 2.0, 14.0)
                .into_iter()
                .chain([
                    Op::Add(rect(6.0, 13.0, 26.0, 14.6)),
                    Op::Add(rect(6.0, 17.4, 26.0, 19.0)),
                ])
                .collect(),
            centre,
        ),
        (
            "all-scroll",
            four_way()
                .into_iter()
                .chain([Op::Add(circle(centre, 3.5))])
                .collect(),
            centre,
        ),
        ("zoom-in", lens(false), (13.0, 13.0)),
        ("zoom-out", lens(true), (13.0, 13.0)),
    ]
}

/// Set (or clear) the samples inside `poly` on a `n`×`n` grid of samples, `scale` samples per
/// unit, by scanline with the even-odd rule.
fn fill(mask: &mut [bool], n: usize, scale: f32, poly: &Poly, value: bool) {
    let pts = &poly.0;
    let mut xs = Vec::new();
    for row in 0..n {
        let y = (row as f32 + 0.5) / scale;
        xs.clear();
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            if (a.1 <= y) != (b.1 <= y) {
                xs.push(a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0));
            }
        }
        xs.sort_by(f32::total_cmp);
        for pair in xs.as_chunks::<2>().0 {
            // Samples whose centre lies inside the span.
            let from = (pair[0] * scale - 0.5).ceil().max(0.0) as usize;
            let to = (pair[1] * scale - 0.5).floor().min(n as f32 - 1.0);
            if to < 0.0 {
                continue;
            }
            for x in from..=(to as usize) {
                mask[row * n + x] = value;
            }
        }
    }
}

/// The chamfer (3-4) distance from each sample to the nearest set one, in thirds of a sample.
fn distance(mask: &[bool], n: usize) -> Vec<u32> {
    const FAR: u32 = u32::MAX / 2;
    let mut d: Vec<u32> = mask.iter().map(|&m| if m { 0 } else { FAR }).collect();
    let at = |x: usize, y: usize| y * n + x;
    for y in 0..n {
        for x in 0..n {
            let mut v = d[at(x, y)];
            if x > 0 {
                v = v.min(d[at(x - 1, y)] + 3);
            }
            if y > 0 {
                v = v.min(d[at(x, y - 1)] + 3);
                if x > 0 {
                    v = v.min(d[at(x - 1, y - 1)] + 4);
                }
                if x + 1 < n {
                    v = v.min(d[at(x + 1, y - 1)] + 4);
                }
            }
            d[at(x, y)] = v;
        }
    }
    for y in (0..n).rev() {
        for x in (0..n).rev() {
            let mut v = d[at(x, y)];
            if x + 1 < n {
                v = v.min(d[at(x + 1, y)] + 3);
            }
            if y + 1 < n {
                v = v.min(d[at(x, y + 1)] + 3);
                if x + 1 < n {
                    v = v.min(d[at(x + 1, y + 1)] + 4);
                }
                if x > 0 {
                    v = v.min(d[at(x - 1, y + 1)] + 4);
                }
            }
            d[at(x, y)] = v;
        }
    }
    d
}

/// The picture `ops` at `size` px: premultiplied ARGB, row by row.
fn render(ops: &[Op], size: u32) -> Vec<u32> {
    let px = size as usize;
    let n = px * SS;
    let scale = n as f32 / GRID;
    let mut mask = vec![false; n * n];
    for op in ops {
        match op {
            Op::Add(p) => fill(&mut mask, n, scale, p, true),
            Op::Cut(p) => fill(&mut mask, n, scale, p, false),
        }
    }
    let dist = distance(&mask, n);
    let edge = (EDGE * scale * 3.0).round() as u32;
    let mut out = Vec::with_capacity(px * px);
    for y in 0..px {
        for x in 0..px {
            let (mut white, mut any) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let i = (y * SS + sy) * n + x * SS + sx;
                    if mask[i] {
                        white += 1;
                        any += 1;
                    } else if dist[i] <= edge {
                        any += 1;
                    }
                }
            }
            let total = (SS * SS) as u32;
            let a = (any * 255 + total / 2) / total;
            let w = (white * 255 + total / 2) / total;
            out.push(a << 24 | w << 16 | w << 8 | w);
        }
    }
    out
}

/// An Xcursor file holding one image per size of `ops`, each with its hotspot.
fn xcursor(ops: &[Op], hotspot: Pt) -> Vec<u8> {
    const MAGIC: &[u8; 4] = b"Xcur";
    const FILE_HEADER: u32 = 16;
    const IMAGE_TYPE: u32 = 0xfffd_0002;
    const IMAGE_HEADER: u32 = 36;
    let mut out = Vec::new();
    let put = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    out.extend_from_slice(MAGIC);
    put(&mut out, FILE_HEADER);
    put(&mut out, 0x1_0000);
    put(&mut out, SIZES.len() as u32);
    let mut pos = FILE_HEADER + 12 * SIZES.len() as u32;
    for size in SIZES {
        put(&mut out, IMAGE_TYPE);
        put(&mut out, size);
        put(&mut out, pos);
        pos += IMAGE_HEADER + 4 * size * size;
    }
    for size in SIZES {
        let unit = size as f32 / GRID;
        let hot = |v: f32| ((v * unit).round() as u32).min(size - 1);
        put(&mut out, IMAGE_HEADER);
        put(&mut out, IMAGE_TYPE);
        put(&mut out, size);
        put(&mut out, 1);
        put(&mut out, size);
        put(&mut out, size);
        put(&mut out, hot(hotspot.0));
        put(&mut out, hot(hotspot.1));
        put(&mut out, 0);
        for p in render(ops, size) {
            put(&mut out, p);
        }
    }
    out
}

/// Where the cursor files go.
fn dir(root: &Path) -> PathBuf {
    root.join("assets/icons/stormdesk/cursors")
}

/// Every cursor file, by name, as drawn now.
fn files() -> Vec<(&'static str, Vec<u8>)> {
    designs()
        .into_iter()
        .map(|(name, ops, hot)| (name, xcursor(&ops, hot)))
        .collect()
}

/// `cargo xtask cursors`: write the files.
pub fn write(root: &Path) -> Result<()> {
    let dir = dir(root);
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    for (name, bytes) in files() {
        let path = dir.join(name);
        std::fs::write(&path, bytes).with_context(|| path.display().to_string())?;
    }
    println!("wrote {} cursors to {}", designs().len(), dir.display());
    Ok(())
}

/// `cargo xtask check-cursors`: the committed files are what this draws, and nothing else is
/// there.
pub fn check(root: &Path) -> Result<()> {
    let dir = dir(root);
    let mut problems = Vec::new();
    let files = files();
    for (name, bytes) in &files {
        match std::fs::read(dir.join(name)) {
            Ok(on_disk) if on_disk == *bytes => {}
            Ok(_) => problems.push(format!("{name}: differs from what xtask draws")),
            Err(e) => problems.push(format!("{name}: {e}")),
        }
    }
    for entry in std::fs::read_dir(&dir).with_context(|| dir.display().to_string())? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !files.iter().any(|(n, _)| *n == name) {
            problems.push(format!("{name}: not a cursor xtask draws"));
        }
    }
    if !problems.is_empty() {
        bail!(
            "cursor theme out of date (run `cargo xtask cursors`):\n  {}",
            problems.join("\n  ")
        );
    }
    println!("cursors: {} match", files.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cursor-shape-v1 names, from the protocol's enumeration.
    const SHAPES: [&str; 34] = [
        "default",
        "context-menu",
        "help",
        "pointer",
        "progress",
        "wait",
        "cell",
        "crosshair",
        "text",
        "vertical-text",
        "alias",
        "copy",
        "move",
        "no-drop",
        "not-allowed",
        "grab",
        "grabbing",
        "e-resize",
        "n-resize",
        "ne-resize",
        "nw-resize",
        "s-resize",
        "se-resize",
        "sw-resize",
        "w-resize",
        "ew-resize",
        "ns-resize",
        "nesw-resize",
        "nwse-resize",
        "col-resize",
        "row-resize",
        "all-scroll",
        "zoom-in",
        "zoom-out",
    ];

    #[test]
    fn every_shape_has_a_picture() {
        let names: Vec<&str> = designs().iter().map(|d| d.0).collect();
        assert_eq!(names, SHAPES);
    }

    /// Each picture has a white body, a black edge, transparent margins, and its hotspot on
    /// or next to what it draws; no two look the same.
    #[test]
    fn pictures_are_white_with_an_edge() {
        let mut seen = Vec::new();
        for (name, ops, hot) in designs() {
            let px = render(&ops, 32);
            let white = px.iter().filter(|&&p| p == 0xffff_ffff).count();
            // The edge: opaque enough and dark.
            let black = px
                .iter()
                .filter(|&&p| p >> 24 > 0x80 && (p >> 16) & 0xff < 0x80)
                .count();
            assert!(white > 12, "{name}: {white} white");
            assert!(black > 12, "{name}: {black} black");
            assert_eq!(px[0] >> 24, 0, "{name}: corner");
            let (hx, hy) = (hot.0 as i32, hot.1 as i32);
            let near = (-2..=2).any(|dy| {
                (-2..=2).any(|dx| {
                    let (x, y) = (hx + dx, hy + dy);
                    (0..32).contains(&x)
                        && (0..32).contains(&y)
                        && px[(y * 32 + x) as usize] >> 24 > 0
                })
            });
            assert!(near, "{name}: hotspot {hot:?} on nothing");
            assert!(!seen.contains(&px), "{name} looks like another");
            seen.push(px);
        }
    }

    #[test]
    fn the_file_is_xcursor() {
        let (_, ops, hot) = designs().remove(0);
        let f = xcursor(&ops, hot);
        assert_eq!(&f[0..4], b"Xcur");
        let word = |at: usize| u32::from_le_bytes([f[at], f[at + 1], f[at + 2], f[at + 3]]);
        assert_eq!(word(12), 3);
        let mut expected = 16 + 12 * SIZES.len();
        for (i, size) in SIZES.into_iter().enumerate() {
            let toc = 16 + 12 * i;
            assert_eq!((word(toc), word(toc + 4)), (0xfffd_0002, size));
            let at = word(toc + 8) as usize;
            assert_eq!(at, expected);
            // Header: size, type, nominal size, version, width, height, hotspot, delay.
            assert_eq!(word(at + 8), size);
            assert_eq!((word(at + 16), word(at + 20)), (size, size));
            assert_eq!(word(at + 24), (3.0 * size as f32 / 32.0).round() as u32);
            expected += 36 + 4 * (size * size) as usize;
        }
        assert_eq!(f.len(), expected);
    }
}
