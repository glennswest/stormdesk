//! Pictures from files (THEME-005, THEME-010), at the size they are shown at.

use std::path::Path;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// A larger file is no icon.
const MAX_BYTES: u64 = 4 << 20;

/// The picture in `path`, for a square of `size` pixels. `None` for a file that is none.
pub fn read(path: &Path, size: u32) -> Option<Image> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let image = Image::load_from_path(path).ok()?;
    if path.extension().is_some_and(|e| e == "svg") {
        // Drawn at the size it is shown at.
        return Some(image);
    }
    // The renderer takes the nearest pixel, which leaves a larger picture ragged.
    Some(shrunk(&image.to_rgba8()?, size).map_or(image, Image::from_rgba8_premultiplied))
}

/// `from` made to fit `size` × `size`, each pixel the mean of those it covers, premultiplied. `None`
/// for one that fits already.
fn shrunk(
    from: &SharedPixelBuffer<Rgba8Pixel>,
    size: u32,
) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (w, h) = (from.width(), from.height());
    let longest = w.max(h);
    if longest <= size || w == 0 || h == 0 {
        return None;
    }
    let scaled = |v: u32| {
        let v = (u64::from(v) * u64::from(size)).div_ceil(u64::from(longest));
        u32::try_from(v).unwrap_or(size).max(1)
    };
    let (to_w, to_h) = (scaled(w), scaled(h));
    // The pixels of a side of `of` that pixel `i` of `to` covers.
    let covers = |i: u32, of: u32, to: u32| {
        let at = |i: u32| u64::from(i) * u64::from(of);
        let (start, end) = (at(i) / u64::from(to), at(i + 1).div_ceil(u64::from(to)));
        start as usize..end as usize
    };
    let pixels = from.as_slice();
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(to_w, to_h);
    for (i, to) in (0u32..).zip(out.make_mut_slice()) {
        let (x, y) = (i % to_w, i / to_w);
        let mut sum = [0u64; 4];
        let mut count = 0;
        for row in covers(y, h, to_h) {
            let line = row * w as usize;
            for column in covers(x, w, to_w) {
                let p = pixels[line + column];
                let a = u64::from(p.a);
                sum[0] += u64::from(p.r) * a;
                sum[1] += u64::from(p.g) * a;
                sum[2] += u64::from(p.b) * a;
                sum[3] += a;
                count += 1;
            }
        }
        // Means of values up to 255.
        let colour = |s: u64| (s / (255 * count)) as u8;
        *to = Rgba8Pixel {
            r: colour(sum[0]),
            g: colour(sum[1]),
            b: colour(sum[2]),
            a: (sum[3] / count) as u8,
        };
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_picture_is_averaged() {
        let mut from = SharedPixelBuffer::<Rgba8Pixel>::new(80, 40);
        // Every other column is opaque white, the rest is transparent.
        for (i, p) in from.make_mut_slice().iter_mut().enumerate() {
            let v = if i % 2 == 0 { 255 } else { 0 };
            *p = Rgba8Pixel::new(v, v, v, v);
        }
        let to = shrunk(&from, 20).unwrap();
        assert_eq!((to.width(), to.height()), (20, 10));
        let half = Rgba8Pixel::new(127, 127, 127, 127);
        assert!(to.as_slice().iter().all(|p| *p == half));
        assert!(shrunk(&from, 80).is_none());
    }
}
