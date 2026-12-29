//! The font families to choose from (THEME-013): those installed that have the Latin letters, and for the
//! terminal those of them whose characters are all as wide.

use std::sync::OnceLock;

use fontique::{Collection, CollectionOptions};

/// The installed families, by name.
#[derive(Debug, Default)]
pub struct Families {
    pub all: Vec<String>,
    pub monospace: Vec<String>,
}

/// What a font file says of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Traits {
    latin: bool,
    monospace: bool,
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    let b = data.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes(b.try_into().ok()?)))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(b.try_into().ok()?))
}

/// Read them from font `index` of an OpenType file: `post` says whether its characters are all as wide,
/// `OS/2` which scripts it is made for.
fn traits(data: &[u8], index: u32) -> Option<Traits> {
    let font = if data.starts_with(b"ttcf") {
        let entry = usize::try_from(index)
            .ok()?
            .checked_mul(4)?
            .checked_add(12)?;
        u32_at(data, entry)? as usize
    } else {
        0
    };
    let tables = u16_at(data, font.checked_add(4)?)?;
    let table = |tag: &[u8]| {
        (0..tables)
            .map(|i| font + 12 + 16 * i)
            .find(|at| data.get(*at..at + 4) == Some(tag))
            .and_then(|at| u32_at(data, at + 8))
            .map(|at| at as usize)
    };
    // Basic Latin and Latin-1: a font of symbols or of another script alone lacks one of them.
    let scripts = u32_at(data, table(b"OS/2")?.checked_add(42)?)?;
    let fixed = u32_at(data, table(b"post")?.checked_add(12)?)?;
    Some(Traits {
        latin: scripts & 0b11 == 0b11,
        monospace: fixed != 0,
    })
}

fn read() -> Families {
    let mut fonts = Collection::new(CollectionOptions::default());
    let ids: Vec<_> = fonts.family_ids().collect();
    let mut families = Families::default();
    for id in ids {
        let Some(family) = fonts.family(id) else {
            continue;
        };
        let read = family
            .default_font()
            .and_then(|f| traits(f.load(None)?.as_ref(), f.index()));
        // A name that starts with a dot is not for people.
        let Some(t) = read.filter(|t| t.latin && !family.name().starts_with('.')) else {
            continue;
        };
        families.all.push(family.name().into());
        if t.monospace {
            families.monospace.push(family.name().into());
        }
    }
    for list in [&mut families.all, &mut families.monospace] {
        list.sort_by_key(|n| n.to_lowercase());
        list.dedup();
    }
    families
}

/// The families, read once.
pub fn families() -> &'static Families {
    static READ: OnceLock<Families> = OnceLock::new();
    READ.get_or_init(read)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font with only the two tables.
    fn font(scripts: u32, fixed: u32) -> Vec<u8> {
        let mut f = vec![0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
        for (tag, at) in [(b"OS/2", 44u32), (b"post", 90)] {
            f.extend(tag);
            f.extend([0; 4]);
            f.extend(at.to_be_bytes());
            f.extend([0; 4]);
        }
        f.resize(44 + 42, 0);
        f.extend(scripts.to_be_bytes());
        f.resize(90 + 12, 0);
        f.extend(fixed.to_be_bytes());
        f
    }

    #[test]
    fn a_font_says_what_it_is() {
        let is = |latin, monospace| Some(Traits { latin, monospace });
        assert_eq!(traits(&font(0b111, 0), 0), is(true, false));
        assert_eq!(traits(&font(0b11, 1), 0), is(true, true));
        assert_eq!(traits(&font(1 << 13, 0), 0), is(false, false));
        // The first of a collection.
        let mut c = b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10".to_vec();
        let mut inner = font(0b11, 1);
        for at in [20, 36] {
            // Places are from the file's start.
            let place = u32_at(&inner, at).unwrap() + 16;
            inner[at..at + 4].copy_from_slice(&place.to_be_bytes());
        }
        c.extend(inner);
        assert_eq!(traits(&c, 0), is(true, true));
        assert_eq!(traits(&c, u32::MAX), None);
        assert_eq!(traits(b"", 0), None);
        assert_eq!(traits(&font(3, 1)[..60], 0), None, "cut off");
    }
}
