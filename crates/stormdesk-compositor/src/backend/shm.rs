//! Reading client shm buffers (wl_shm). Used to inspect what a client drew, e.g. in the headless
//! test harness (COMP-001).

use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::wayland::shm::with_buffer_contents;

/// A copy of one shm buffer's pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShmImage {
    pub width: i32,
    pub height: i32,
    /// Bytes per row.
    pub stride: i32,
    pub format: Format,
    /// `stride * height` bytes, row 0 first.
    pub bytes: Vec<u8>,
}

impl ShmImage {
    /// The pixel at (`x`, `y`) as a native-endian `u32`, which is how wl_shm defines ARGB8888 and
    /// XRGB8888 (`0xAARRGGBB`). `None` outside the image or for other formats.
    pub fn argb(&self, x: i32, y: i32) -> Option<u32> {
        if !matches!(self.format, Format::Argb8888 | Format::Xrgb8888) {
            return None;
        }
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let at = usize::try_from(y * self.stride + x * 4).ok()?;
        let px: [u8; 4] = self.bytes.get(at..at + 4)?.try_into().ok()?;
        let v = u32::from_le_bytes(px);
        Some(if self.format == Format::Xrgb8888 {
            v | 0xff00_0000
        } else {
            v
        })
    }
}

/// A look at one shm buffer's pixels.
#[derive(Debug, Clone, Copy)]
pub struct ShmView<'a> {
    pub width: i32,
    pub height: i32,
    /// Bytes per row.
    pub stride: i32,
    pub format: Format,
    /// `stride * height` bytes, row 0 first.
    pub bytes: &'a [u8],
}

/// Give the contents of `buffer` to `read` if it is a valid shm buffer.
pub fn read_buffer<R>(buffer: &WlBuffer, read: impl FnOnce(ShmView<'_>) -> R) -> Option<R> {
    with_buffer_contents(buffer, |ptr, len, data| {
        let start = usize::try_from(data.offset).ok()?;
        let size = usize::try_from(data.stride)
            .ok()?
            .checked_mul(usize::try_from(data.height).ok()?)?;
        let end = start.checked_add(size)?;
        if ptr.is_null() || end > len {
            return None;
        }
        // SAFETY: smithay maps the client's pool and guarantees `ptr` is valid for reads of `len`
        // bytes for the duration of this closure (it catches SIGBUS from a pool the client
        // truncated). We read only `start..end`, checked above to lie within `len`, and the slice
        // does not outlive the closure: `read` takes it for any lifetime.
        #[allow(unsafe_code)]
        let pool = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(read(ShmView {
            width: data.width,
            height: data.height,
            stride: data.stride,
            format: data.format,
            bytes: &pool[start..end],
        }))
    })
    .ok()
    .flatten()
}

/// Copy the contents of `buffer` if it is a valid shm buffer.
pub fn copy_buffer(buffer: &WlBuffer) -> Option<ShmImage> {
    read_buffer(buffer, |v| ShmImage {
        width: v.width,
        height: v.height,
        stride: v.stride,
        format: v.format,
        bytes: v.bytes.to_vec(),
    })
}
