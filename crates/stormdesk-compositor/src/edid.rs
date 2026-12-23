//! Who made a monitor (VESA E-EDID, the base block): its maker's three-letter code, its model and
//! its serial number, which are what a display arrangement knows it by (COMP-015).
#![forbid(unsafe_code)]

/// A monitor's identity, as far as its EDID gives one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub make: String,
    pub model: String,
    pub serial: String,
}

const HEADER: [u8; 8] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
/// The base block's size, its checksum included.
const BLOCK: usize = 128;
/// Where the four 18-byte descriptors start.
const DESCRIPTORS: usize = 54;
const TAG_SERIAL: u8 = 0xff;
const TAG_NAME: u8 = 0xfc;

/// The identity in `edid`; `None` where it is not a valid EDID. A monitor without a name is
/// called by its product code, and one without a serial text by its serial number, if any.
pub fn identity(edid: &[u8]) -> Option<Identity> {
    let block = edid.get(..BLOCK)?;
    if block[..8] != HEADER || block.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
        return None;
    }
    let code = u16::from_be_bytes([block[8], block[9]]);
    // Three letters of five bits, 1 for A.
    let make: String = [10, 5, 0]
        .iter()
        .filter_map(|shift| {
            let n = ((code >> shift) & 0x1f) as u8;
            (1..=26).contains(&n).then(|| char::from(b'A' + n - 1))
        })
        .collect();
    let product = u16::from_le_bytes([block[10], block[11]]);
    let number = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
    let text = |tag: u8| {
        block[DESCRIPTORS..DESCRIPTORS + 4 * 18]
            .as_chunks::<18>()
            .0
            .iter()
            .find(|d| d[..3] == [0, 0, 0] && d[3] == tag)
            .map(|d| descriptor_text(&d[5..]))
            .filter(|t| !t.is_empty())
    };
    Some(Identity {
        make,
        model: text(TAG_NAME).unwrap_or_else(|| format!("0x{product:04X}")),
        serial: text(TAG_SERIAL).unwrap_or_else(|| {
            if number == 0 {
                String::new()
            } else {
                format!("0x{number:08X}")
            }
        }),
    })
}

/// A descriptor's text: up to its line feed, without the padding.
fn descriptor_text(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take_while(|b| **b != b'\n' && **b != 0)
        .map(|b| {
            if (0x20..0x7f).contains(b) {
                char::from(*b)
            } else {
                '?'
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An EDID by the maker "ABC", product 0x1234, with these descriptors.
    fn edid(number: u32, texts: &[(u8, &str)]) -> Vec<u8> {
        let mut b = vec![0u8; BLOCK];
        b[..8].copy_from_slice(&HEADER);
        // A = 1, B = 2, C = 3.
        b[8..10].copy_from_slice(&((1u16 << 10) | (2 << 5) | 3).to_be_bytes());
        b[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
        b[12..16].copy_from_slice(&number.to_le_bytes());
        for (i, (tag, text)) in texts.iter().enumerate() {
            let d = &mut b[DESCRIPTORS + i * 18..][..18];
            d[3] = *tag;
            d[5..].fill(b' ');
            d[5..5 + text.len()].copy_from_slice(text.as_bytes());
            if text.len() < 13 {
                d[5 + text.len()] = b'\n';
            }
        }
        seal(&mut b);
        b
    }

    fn seal(b: &mut [u8]) {
        b[BLOCK - 1] = 0;
        let sum = b[..BLOCK].iter().fold(0u8, |s, x| s.wrapping_add(*x));
        b[BLOCK - 1] = 0u8.wrapping_sub(sum);
    }

    fn id(make: &str, model: &str, serial: &str) -> Option<Identity> {
        Some(Identity {
            make: make.into(),
            model: model.into(),
            serial: serial.into(),
        })
    }

    #[test]
    fn the_name_and_serial_come_from_the_descriptors() {
        let e = edid(7, &[(TAG_SERIAL, "SN 0042"), (TAG_NAME, "Wide Screen 9")]);
        assert_eq!(identity(&e), id("ABC", "Wide Screen 9", "SN 0042"));
    }

    #[test]
    fn numbers_stand_in_for_missing_texts() {
        assert_eq!(
            identity(&edid(0xbeef, &[])),
            id("ABC", "0x1234", "0x0000BEEF")
        );
        assert_eq!(identity(&edid(0, &[])), id("ABC", "0x1234", ""));
    }

    #[test]
    fn extensions_after_the_base_block_are_fine() {
        let mut e = edid(0, &[(TAG_NAME, "Panel")]);
        e.extend([0u8; BLOCK]);
        assert_eq!(identity(&e), id("ABC", "Panel", ""));
    }

    #[test]
    fn broken_data_is_no_identity() {
        let good = edid(0, &[]);
        assert_eq!(identity(&good[..100]), None);
        assert_eq!(identity(&[]), None);
        let mut sum = good.clone();
        sum[20] ^= 1;
        assert_eq!(identity(&sum), None);
        let mut header = good;
        header[0] = 1;
        seal(&mut header);
        assert_eq!(identity(&header), None);
    }
}
