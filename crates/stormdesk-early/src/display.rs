//! The boot screen on every monitor: drawn by Slint into memory, and copied to a buffer of the
//! display device's, or to the firmware's framebuffer where there is no device yet.

use std::cell::RefCell;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt as _;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use fontique::Collection;
use rustix::fs::{Dir, Mode, OFlags, openat};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{PhysicalSize, PlatformError};
use stormdesk_compositor::devices::{self, DeviceEvent, Kind};
use stormdesk_compositor::drm::{FirstMode, heads};
use stormdesk_compositor::reexports::drm::Device as DrmDevice;
use stormdesk_compositor::reexports::drm::buffer::{Buffer as _, DrmFourcc};
use stormdesk_compositor::reexports::drm::control::dumbbuffer::DumbBuffer;
use stormdesk_compositor::reexports::drm::control::{ClipRect, Device, framebuffer};
use stormdesk_greeter::boot::BootView;
use stormdesk_proto::login::Stage;

/// Between two tries to light a monitor that could not be.
const AGAIN: Duration = Duration::from_secs(1);

type Next = Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>;

thread_local! {
    /// The window that was made last, for who asked for it.
    static MADE: Next = Next::default();
}

struct EarlyPlatform(Instant);

impl Platform for EarlyPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        MADE.with(|m| m.replace(Some(window.clone())));
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Have Slint draw with these fonts, on this thread.
pub fn install(fonts: Collection) -> Result<()> {
    i_slint_core::font_collection::supply(fonts).context("the font")?;
    slint::platform::set_platform(Box::new(EarlyPlatform(Instant::now())))
        .context("setting Slint up")?;
    Ok(())
}

/// The boot screen in memory.
struct Picture {
    view: BootView,
    window: Rc<MinimalSoftwareWindow>,
    pixels: Vec<PremultipliedRgbaColor>,
    size: (u32, u32),
}

impl Picture {
    /// Of `size` pixels, drawn at `scale` (COMP-025).
    fn new(size: (u32, u32), scale: f64) -> Result<Self> {
        let view = BootView::new()?;
        view.early();
        let window = MADE
            .with(|m| m.borrow_mut().take())
            .context("Slint made no window")?;
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale as f32,
        });
        window.set_size(PhysicalSize::new(size.0, size.1));
        view.show()?;
        Ok(Self {
            view,
            window,
            pixels: vec![PremultipliedRgbaColor::default(); (size.0 * size.1) as usize],
            size,
        })
    }

    /// Draw what changed. The rows it is in, if anything did.
    fn draw(&mut self) -> Option<std::ops::Range<usize>> {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let mut rows = None;
        self.window.draw_if_needed(|renderer| {
            let region = renderer.render(self.pixels.as_mut_slice(), width);
            let top = usize::try_from(region.bounding_box_origin().y).unwrap_or(0);
            let end = top + region.bounding_box_size().height as usize;
            rows = Some(top.min(height)..end.min(height));
        });
        rows.filter(|r| !r.is_empty())
    }

    /// One row as the display has it: 32 bits, blue first.
    fn row(&self, y: usize) -> impl Iterator<Item = [u8; 4]> + '_ {
        let width = self.size.0 as usize;
        self.pixels[y * width..(y + 1) * width]
            .iter()
            .map(|p| [p.blue, p.green, p.red, 0xff])
    }
}

/// A display device.
#[derive(Debug)]
struct Card(OwnedFd);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl DrmDevice for Card {}
impl Device for Card {}

/// A monitor of a display device.
struct Monitor {
    head: FirstMode,
    buffer: DumbBuffer,
    frame: framebuffer::Handle,
    picture: Picture,
    lit: bool,
}

impl Monitor {
    fn new(card: &Card, head: FirstMode) -> Result<Self> {
        let (w, h) = head.mode.size();
        let size = (u32::from(w), u32::from(h));
        let buffer = card.create_dumb_buffer(size, DrmFourcc::Xrgb8888, 32)?;
        let frame = card.add_framebuffer(&buffer, 24, 32)?;
        Ok(Self {
            head,
            buffer,
            frame,
            picture: Picture::new(size, head.scale)?,
            lit: false,
        })
    }

    fn draw(&mut self, card: &Card) -> io::Result<()> {
        if let Some(rows) = self.picture.draw() {
            let pitch = self.buffer.pitch() as usize;
            let mut memory = card.map_dumb_buffer(&mut self.buffer)?;
            for y in rows.clone() {
                let line = &mut memory[y * pitch..];
                for (to, pixel) in line
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(self.picture.row(y))
                {
                    *to = pixel;
                }
            }
            drop(memory);
            if self.lit {
                let side = |v: usize| u16::try_from(v).unwrap_or(u16::MAX);
                let clip =
                    ClipRect::new(0, side(rows.start), self.head.mode.size().0, side(rows.end));
                // Devices that show the buffer itself have nothing to be told.
                let _ = card.dirty_framebuffer(self.frame, &[clip]);
            }
        }
        if !self.lit {
            card.set_crtc(
                self.head.crtc,
                Some(self.frame),
                (0, 0),
                &[self.head.connector],
                Some(self.head.mode),
            )?;
            self.lit = true;
        }
        Ok(())
    }
}

/// A display device in use.
struct Used {
    name: String,
    card: Card,
    monitors: Vec<Monitor>,
    /// Off the display, or about to be: their memory is given back once the others are drawn.
    old: Vec<Monitor>,
    /// How many monitors there were at the last look, and when that was.
    looked: Option<(usize, Instant)>,
}

impl Used {
    /// Have a picture for each monitor there is now, and none for others. A monitor is asked what
    /// it is each time, which takes a while: only when the kernel says that something `changed`, or
    /// one is still dark.
    fn look(&mut self, changed: bool, stages: &[Stage]) {
        let dark = |wanted: usize| self.monitors.is_empty() || self.monitors.len() < wanted;
        if self
            .looked
            .is_some_and(|(wanted, at)| !changed && !(dark(wanted) && at.elapsed() >= AGAIN))
        {
            return;
        }
        let heads = heads(&self.card).unwrap_or_default();
        self.looked = Some((heads.len(), Instant::now()));
        let same = |a: &FirstMode, b: &FirstMode| {
            (a.connector, a.crtc) == (b.connector, b.crtc) && a.mode == b.mode
        };
        let (stay, gone) = std::mem::take(&mut self.monitors)
            .into_iter()
            .partition(|m| heads.iter().any(|h| same(h, &m.head)));
        self.monitors = stay;
        self.old.extend::<Vec<_>>(gone);
        for head in heads {
            if self.monitors.iter().any(|m| same(&m.head, &head)) {
                continue;
            }
            match Monitor::new(&self.card, head) {
                Ok(m) => {
                    m.picture.view.update(stages, false);
                    self.monitors.push(m);
                }
                Err(e) => eprintln!("stormdesk-early: a monitor: {e:#}"),
            }
        }
    }

    fn draw(&mut self) {
        for mut m in std::mem::take(&mut self.monitors) {
            let new = !m.lit;
            match m.draw(&self.card) {
                Ok(()) => {
                    if new {
                        let (w, h) = m.picture.size;
                        eprintln!("stormdesk-early: drawing on {}, {w}x{h}", self.name);
                    }
                    self.monitors.push(m);
                }
                // It is gone, or another program's: looked for anew.
                Err(_) => self.old.push(m),
            }
        }
        // An error means that they went with their device.
        for m in self.old.drain(..) {
            let _ = self.card.destroy_framebuffer(m.frame);
            let _ = self.card.destroy_dumb_buffer(m.buffer);
        }
    }
}

/// The firmware's framebuffer.
struct Firmware {
    file: File,
    stride: usize,
    depth: Depth,
    picture: Picture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    Bits16,
    Bits32,
}

impl Firmware {
    fn draw(&mut self) -> io::Result<()> {
        let Some(rows) = self.picture.draw() else {
            return Ok(());
        };
        for y in rows {
            let line: Vec<u8> = match self.depth {
                Depth::Bits32 => self.picture.row(y).flatten().collect(),
                Depth::Bits16 => self.picture.row(y).flat_map(rgb565).collect(),
            };
            self.file.write_all_at(&line, (y * self.stride) as u64)?;
        }
        Ok(())
    }
}

fn rgb565([b, g, r, _]: [u8; 4]) -> [u8; 2] {
    let (r, g, b) = (u16::from(r >> 3), u16::from(g >> 2), u16::from(b >> 3));
    ((r << 11) | (g << 5) | b).to_le_bytes()
}

/// The displays there are, looked for again and again: drivers come one after the other.
pub struct Displays {
    dev: OwnedFd,
    sys: OwnedFd,
    /// The kernel's messages, `None` where it has none.
    news: Option<devices::Monitor>,
    cards: Vec<Used>,
    firmware: Option<Firmware>,
    stages: Vec<Stage>,
}

impl Displays {
    pub fn new(dev: OwnedFd, sys: OwnedFd) -> Self {
        Self {
            dev,
            sys,
            news: devices::Monitor::new()
                .inspect_err(|e| eprintln!("stormdesk-early: no news of monitors: {e}"))
                .ok(),
            cards: Vec::new(),
            firmware: None,
            stages: Vec::new(),
        }
    }

    /// Use what display devices have come, and forget those that went.
    pub fn look(&mut self) {
        let news = std::iter::from_fn(|| self.news.as_ref()?.next());
        // All are read, so that none is left for the next look.
        let ours = news.filter(|event| match event {
            DeviceEvent::Changed(d) => d.kind == Kind::Display,
            DeviceEvent::Lost => true,
            DeviceEvent::Added(_) | DeviceEvent::Removed(_) => false,
        });
        let changed = ours.count() > 0;
        let names = self.card_names();
        self.cards.retain(|c| names.contains(&c.name));
        for name in names {
            if !self.cards.iter().any(|c| c.name == name)
                && let Ok(card) = self.open(&format!("dri/{name}"))
            {
                self.cards.push(Used {
                    name,
                    card: Card(card),
                    monitors: Vec::new(),
                    old: Vec::new(),
                    looked: None,
                });
            }
        }
        for used in &mut self.cards {
            used.look(changed, &self.stages);
        }
        if !self.cards.is_empty() {
            // Its driver has the display, and the firmware's framebuffer with it.
            self.firmware = None;
        } else if self.firmware.is_none() {
            self.firmware = self.open_firmware();
            if let Some(f) = &self.firmware {
                let (w, h) = f.picture.size;
                eprintln!("stormdesk-early: drawing on the firmware's framebuffer, {w}x{h}");
                f.picture.view.update(&self.stages, false);
            }
        }
    }

    fn card_names(&self) -> Vec<String> {
        let flags = OFlags::DIRECTORY | OFlags::CLOEXEC;
        let Ok(dir) = openat(&self.dev, "dri", flags, Mode::empty()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = Dir::new(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().ok().map(str::to_owned))
            .filter(|n| n.starts_with("card"))
            .collect();
        names.sort();
        names
    }

    fn open(&self, path: &str) -> rustix::io::Result<OwnedFd> {
        openat(
            &self.dev,
            path,
            OFlags::RDWR | OFlags::CLOEXEC,
            Mode::empty(),
        )
    }

    fn open_firmware(&self) -> Option<Firmware> {
        let read = |name: &str| -> Option<String> {
            let path = format!("class/graphics/fb0/{name}");
            let file = openat(
                &self.sys,
                path,
                OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            io::read_to_string(File::from(file)).ok()
        };
        let depth = match read("bits_per_pixel")?.trim() {
            "32" => Depth::Bits32,
            "16" => Depth::Bits16,
            _ => return None,
        };
        let size = read("virtual_size")?;
        let (w, h) = size.trim().split_once(',')?;
        Some(Firmware {
            stride: read("stride")?.trim().parse().ok()?,
            depth,
            // Nothing says how large it is.
            picture: Picture::new((w.parse().ok()?, h.parse().ok()?), 1.0).ok()?,
            file: File::from(self.open("fb0").ok()?),
        })
    }

    pub fn update(&mut self, stages: &[Stage]) {
        if self.stages == stages {
            return;
        }
        self.stages = stages.to_vec();
        for p in self.pictures() {
            p.view.update(stages, false);
        }
    }

    fn pictures(&self) -> impl Iterator<Item = &Picture> {
        let monitors = self.cards.iter().flat_map(|c| &c.monitors);
        monitors
            .map(|m| &m.picture)
            .chain(self.firmware.iter().map(|f| &f.picture))
    }

    pub fn draw(&mut self) {
        slint::platform::update_timers_and_animations();
        for used in &mut self.cards {
            used.draw();
        }
        if self.firmware.as_mut().is_some_and(|f| f.draw().is_err()) {
            self.firmware = None;
        }
    }

    /// Let another program change what the display devices show.
    pub fn let_go(&self) {
        for c in &self.cards {
            if let Err(e) = c.card.release_master_lock() {
                eprintln!("stormdesk-early: letting {} go: {e}", c.name);
            }
        }
    }

    /// Whether nothing of ours is on a monitor any more. Closing the device before would turn it
    /// dark. What is in the firmware's framebuffer stays in any case.
    pub fn replaced(&self) -> bool {
        self.cards.iter().all(|c| {
            c.monitors.iter().all(|m| {
                c.card
                    .get_crtc(m.head.crtc)
                    .ok()
                    .is_none_or(|crtc| crtc.framebuffer() != Some(m.frame))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stormdesk_proto::login::Progress;

    /// BOOT-009-e, with files in place of the kernel's.
    #[test]
    fn boot_009_e_the_firmwares_framebuffer() {
        install(crate::font::load().unwrap()).unwrap();
        const SIZE: (usize, usize) = (640, 480);
        const ROOM: usize = 64;
        let root = std::env::temp_dir().join(format!("stormdesk-early-{}", std::process::id()));
        for bytes in [4, 2] {
            let (dev, sys) = (root.join("dev"), root.join("sys"));
            let about = sys.join("class/graphics/fb0");
            std::fs::create_dir_all(&about).unwrap();
            std::fs::create_dir_all(&dev).unwrap();
            let stride = SIZE.0 * bytes + ROOM;
            for (name, value) in [
                ("bits_per_pixel", format!("{}\n", bytes * 8)),
                ("virtual_size", format!("{},{}\n", SIZE.0, SIZE.1)),
                ("stride", format!("{stride}\n")),
            ] {
                std::fs::write(about.join(name), value).unwrap();
            }
            std::fs::write(dev.join("fb0"), vec![0x55; stride * SIZE.1]).unwrap();

            let open = |path| OwnedFd::from(File::open(path).unwrap());
            let mut displays = Displays::new(open(&dev), open(&sys));
            displays.look();
            displays.draw();
            let first = std::fs::read(dev.join("fb0")).unwrap();
            assert_eq!(first.len(), stride * SIZE.1);
            let colours: std::collections::HashSet<&[u8]> = first
                .chunks(stride)
                .flat_map(|row| row[..stride - ROOM].chunks(bytes))
                .collect();
            assert!(colours.len() > 10, "{} colours", colours.len());
            assert!(
                first
                    .chunks(stride)
                    .all(|row| row[stride - ROOM..].iter().all(|b| *b == 0x55))
            );

            displays.update(&[Stage {
                name: "Network".into(),
                progress: Progress::Failed,
                reason: "no answer".into(),
            }]);
            displays.draw();
            assert!(first != std::fs::read(dev.join("fb0")).unwrap());
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn sixteen_bits() {
        assert_eq!(rgb565([0, 0, 0xff, 0xff]), 0xf800u16.to_le_bytes());
        assert_eq!(rgb565([0, 0xff, 0, 0xff]), 0x07e0u16.to_le_bytes());
        assert_eq!(rgb565([0xff, 0, 0, 0xff]), 0x001fu16.to_le_bytes());
    }
}
