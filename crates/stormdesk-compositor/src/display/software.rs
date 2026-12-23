//! The scene drawn with the CPU ([`Canvas`]) and shown from the kernel's "dumb" buffers, which
//! every display device has: no library of the device's is needed.
//!
//! The canvas is in ordinary memory, since a display's own may be slow to read. Each frame, what
//! changed since a buffer was last shown is copied to it, and the monitor turns to that buffer at
//! its next refresh.
#![forbid(unsafe_code)]

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::dumb::{DumbAllocator, DumbBuffer};
use smithay::backend::allocator::{Allocator, Format, Fourcc, Modifier};
use smithay::backend::drm::dumb::{DumbFramebuffer, framebuffer_from_dumb_buffer};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmSurface, PlaneConfig, PlaneState};
use smithay::output::Output;
use smithay::reexports::drm::buffer::Buffer as _;
use smithay::reexports::drm::control::{Device as _, Mode as KmsMode, connector, crtc};
use smithay::utils::{Rectangle, Transform};

use super::compose::{Area, Canvas, gather};
use super::{CardError, failed};
use crate::render::Artwork;
use crate::state::State;

/// A display device's buffers.
pub(crate) struct Painter {
    fd: DrmDeviceFd,
}

impl Painter {
    pub(crate) fn open(fd: DrmDeviceFd) -> Result<Self, CardError> {
        Ok(Self { fd })
    }

    /// Whether the CPU does the drawing.
    pub(crate) fn software(&self) -> bool {
        true
    }

    /// The device clients should draw with, where there is one.
    pub(crate) fn device(&self) -> Option<u64> {
        None
    }

    /// The formats of clients' GPU buffers it draws from: none.
    pub(crate) fn formats(&self) -> Vec<Format> {
        Vec::new()
    }

    /// Take a client's GPU buffer: none are offered.
    pub(crate) fn import(&mut self, _: &Dmabuf) -> Result<(), CardError> {
        Err(failed("a client's buffer")("only memory buffers are drawn"))
    }

    /// Start showing `output` on the monitor at `connector`.
    pub(crate) fn screen(
        &self,
        drm: &mut DrmDevice,
        _: &Output,
        crtc: crtc::Handle,
        connector: connector::Handle,
        mode: KmsMode,
    ) -> Result<Screen, CardError> {
        let buffers = Shown::pair(&self.fd, mode)?;
        let surface = drm
            .create_surface(crtc, mode, &[connector])
            .map_err(failed("setting the mode"))?;
        Ok(Screen {
            surface,
            canvas: Canvas::new(size(mode)),
            buffers,
            old: Vec::new(),
            back: 0,
            owed: true,
        })
    }
}

/// A buffer a monitor can show.
struct Shown {
    /// Dropped before the buffer it is of.
    frame: DumbFramebuffer,
    buffer: DumbBuffer,
    /// What the canvas has changed since this was drawn.
    stale: Vec<Area>,
}

impl Shown {
    fn pair(fd: &DrmDeviceFd, mode: KmsMode) -> Result<[Self; 2], CardError> {
        Ok([Self::new(fd, mode)?, Self::new(fd, mode)?])
    }

    fn new(fd: &DrmDeviceFd, mode: KmsMode) -> Result<Self, CardError> {
        let (w, h) = mode.size();
        let buffer = DumbAllocator::new(fd.clone())
            .create_buffer(w.into(), h.into(), Fourcc::Xrgb8888, &[Modifier::Linear])
            .map_err(failed("its buffers"))?;
        let frame =
            framebuffer_from_dumb_buffer(fd, &buffer, true).map_err(failed("its buffers"))?;
        Ok(Self {
            frame,
            buffer,
            stale: vec![Rectangle::from_size(size(mode).into())],
        })
    }

    /// Bring it up to date with `canvas`.
    fn copy(&mut self, fd: &DrmDeviceFd, canvas: &Canvas) -> std::io::Result<()> {
        // The buffer outlives this use of its handle.
        let mut handle = *self.buffer.handle();
        let pitch = handle.pitch() as usize;
        let mut memory = fd.map_dumb_buffer(&mut handle)?;
        for area in self.stale.drain(..) {
            canvas.copy(area, &mut memory, pitch);
        }
        Ok(())
    }
}

/// A monitor's frames.
pub(crate) struct Screen {
    /// Dropped first: it stops the monitor showing the buffers.
    surface: DrmSurface,
    canvas: Canvas,
    buffers: [Shown; 2],
    /// The buffers of the mode before, on the monitor until the next frame is.
    old: Vec<Shown>,
    /// The buffer the monitor does not show.
    back: usize,
    /// The canvas has something the monitor was not given.
    owed: bool,
}

impl Screen {
    pub(crate) fn use_mode(&mut self, mode: KmsMode) -> Result<(), CardError> {
        let buffers = Shown::pair(self.surface.device_fd(), mode)?;
        self.surface
            .use_mode(mode)
            .map_err(failed("setting the mode"))?;
        self.old
            .extend(std::mem::replace(&mut self.buffers, buffers));
        self.canvas = Canvas::new(size(mode));
        self.back = 0;
        self.owed = true;
        Ok(())
    }

    /// The frame queued last is on the monitor.
    pub(crate) fn shown(&mut self) -> Result<(), CardError> {
        self.old.clear();
        Ok(())
    }

    /// Someone else had the display: take it as it is now and show everything again.
    pub(crate) fn reset(&mut self) -> Result<(), CardError> {
        self.owed = true;
        self.surface
            .reset_state()
            .map_err(failed("taking an output back"))
    }

    /// Draw what `output` shows and queue the frame. Whether there was anything new to show.
    pub(crate) fn draw(
        &mut self,
        painter: &mut Painter,
        art: &mut Artwork,
        state: &State,
        output: &Output,
    ) -> Result<bool, CardError> {
        let changed = self.canvas.draw(art, state, &output.name());
        if changed.is_empty() && !self.owed {
            return Ok(false);
        }
        // Kept where showing it fails: the next try owes it still.
        self.owed = true;
        for b in &mut self.buffers {
            gather(&mut b.stale, &changed);
        }
        let back = &mut self.buffers[self.back];
        back.copy(&painter.fd, &self.canvas)
            .map_err(failed("filling a buffer"))?;
        let (w, h) = self.canvas.size();
        let plane = PlaneState {
            handle: self.surface.plane(),
            config: Some(PlaneConfig {
                src: Rectangle::from_size((f64::from(w), f64::from(h)).into()),
                dst: Rectangle::from_size((w, h).into()),
                transform: Transform::Normal,
                alpha: 1.0,
                damage_clips: None,
                fb: *back.frame.as_ref(),
                fence: None,
            }),
        };
        if self.surface.commit_pending() {
            self.surface.commit([plane], true)
        } else {
            self.surface.page_flip([plane], true)
        }
        .map_err(failed("showing the frame"))?;
        self.owed = false;
        self.back = 1 - self.back;
        Ok(true)
    }
}

fn size(mode: KmsMode) -> (i32, i32) {
    let (w, h) = mode.size();
    (w.into(), h.into())
}
