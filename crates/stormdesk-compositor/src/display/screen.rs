//! The scene drawn with the CPU ([`Canvas`]) and shown from the kernel's "dumb" buffers, which
//! every display device has: no library of the device's is needed.
//!
//! The canvas is in ordinary memory, since a display's own may be slow to read. Each frame, what
//! changed since a buffer was last shown is copied to it, and the monitor turns to that buffer at
//! its next refresh.
#![forbid(unsafe_code)]

use smithay::backend::allocator::dumb::{DumbAllocator, DumbBuffer};
use smithay::backend::allocator::{Allocator, Fourcc, Modifier};
use smithay::backend::drm::dumb::{DumbFramebuffer, framebuffer_from_dumb_buffer};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmSurface, PlaneConfig, PlaneState};
use smithay::reexports::drm::buffer::Buffer as _;
use smithay::reexports::drm::control::{Device as _, Mode as KmsMode, connector, crtc};
use smithay::utils::{Rectangle, Transform};

use super::compose::{Area, Canvas, gather};
use super::{CardError, failed};
use crate::arrangement::{Rotation, fit};
use crate::render::Artwork;
use crate::state::{State, rotation_of};

/// A buffer a monitor can show.
struct Shown {
    /// Dropped before the buffer it is of.
    frame: DumbFramebuffer,
    buffer: DumbBuffer,
    /// What the canvas has changed since this was drawn.
    stale: Vec<Area>,
    /// What is beside the canvas is black.
    clean: bool,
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
            clean: false,
        })
    }

    /// Bring it up to date with `canvas`, which is in the middle of the monitor's `full` size, turned.
    fn copy(
        &mut self,
        fd: &DrmDeviceFd,
        canvas: &Canvas,
        full: (i32, i32),
        rotation: Rotation,
    ) -> std::io::Result<()> {
        // The buffer outlives this use of its handle.
        let mut handle = *self.buffer.handle();
        let pitch = handle.pitch() as usize;
        let mut memory = fd.map_dumb_buffer(&mut handle)?;
        if !self.clean {
            memory.fill(0);
            self.clean = true;
        }
        let (w, h) = rotation.turned(canvas.size());
        let beside = |full: i32, part: i32| usize::try_from((full - part) / 2).unwrap_or(0);
        let first = beside(full.1, h) * pitch + beside(full.0, w) * 4;
        if let Some(memory) = memory.get_mut(first..) {
            if rotation.is_normal() {
                canvas.copy(&self.stale, memory, pitch);
            } else {
                canvas.copy_turned(&self.stale, memory, pitch, rotation);
            }
        }
        self.stale.clear();
        Ok(())
    }
}

/// A monitor's frames.
pub(crate) struct Screen {
    /// Dropped first: it stops the monitor showing the buffers.
    surface: DrmSurface,
    canvas: Canvas,
    /// The mode's size: the canvas is smaller where it shows another monitor's desktop.
    full: (i32, i32),
    /// How the canvas is turned on it.
    rotation: Rotation,
    /// Turned off, until the next frame.
    dark: bool,
    buffers: [Shown; 2],
    /// The buffers of the mode before, on the monitor until the next frame is.
    old: Vec<Shown>,
    /// The buffer the monitor does not show.
    back: usize,
    /// The canvas has something the monitor was not given.
    owed: bool,
}

impl Screen {
    /// Start showing frames on the monitor at `connector`.
    pub(crate) fn new(
        drm: &mut DrmDevice,
        crtc: crtc::Handle,
        connector: connector::Handle,
        mode: KmsMode,
    ) -> Result<Self, CardError> {
        let buffers = Shown::pair(drm.device_fd(), mode)?;
        let surface = drm
            .create_surface(crtc, mode, &[connector])
            .map_err(failed("setting the mode"))?;
        Ok(Self {
            surface,
            canvas: Canvas::new(size(mode)),
            full: size(mode),
            rotation: Rotation::Normal,
            dark: false,
            buffers,
            old: Vec::new(),
            back: 0,
            owed: true,
        })
    }

    pub(crate) fn use_mode(&mut self, mode: KmsMode) -> Result<(), CardError> {
        let buffers = Shown::pair(self.surface.device_fd(), mode)?;
        self.surface
            .use_mode(mode)
            .map_err(failed("setting the mode"))?;
        self.old
            .extend(std::mem::replace(&mut self.buffers, buffers));
        self.full = size(mode);
        self.canvas = Canvas::new(self.full);
        self.back = 0;
        self.owed = true;
        Ok(())
    }

    /// The frame queued last is on the monitor.
    pub(crate) fn shown(&mut self) -> Result<(), CardError> {
        self.old.clear();
        Ok(())
    }

    /// Whether another frame is due whatever happens (COMP-013).
    pub(crate) fn is_fading(&self) -> bool {
        !self.dark && self.canvas.is_fading()
    }

    /// Someone else had the display: take it as it is now and show everything again.
    pub(crate) fn reset(&mut self) -> Result<(), CardError> {
        // Nothing is counted on to be as it was, neither what the buffers hold nor what is shown.
        self.dark = false;
        self.begin_again();
        self.surface
            .reset_state()
            .map_err(failed("taking an output back"))
    }

    /// Everything is to be copied and shown again.
    fn begin_again(&mut self) {
        let whole = Rectangle::from_size(self.canvas.size().into());
        for b in &mut self.buffers {
            b.stale = vec![whole];
            b.clean = false;
        }
        self.owed = true;
    }

    /// Draw on a canvas of this size, turned.
    fn lay(&mut self, size: (i32, i32), rotation: Rotation) {
        if self.rotation != rotation {
            self.rotation = rotation;
            self.begin_again();
        }
        if self.canvas.size() != size {
            self.canvas = Canvas::new(size);
            self.begin_again();
        }
    }

    /// Turn the monitor off, as nothing is on it (COMP-027).
    pub(crate) fn turn_off(&mut self) -> Result<(), CardError> {
        if self.dark {
            return Ok(());
        }
        self.surface.clear().map_err(failed("turning it off"))?;
        self.dark = true;
        self.owed = true;
        Ok(())
    }

    /// Draw what the output called `name`, `logical` pixels large, shows, as large as it fits on
    /// this monitor, the one on `on`, and queue the frame. Whether there was anything new to show.
    pub(crate) fn mirror(
        &mut self,
        art: &mut Artwork,
        state: &State,
        (name, on): (&str, &str),
        logical: (i32, i32),
    ) -> Result<bool, CardError> {
        let (scale, size) = fit(logical, self.full);
        self.lay(size, Rotation::Normal);
        let changed = self.canvas.draw_for(art, state, (name, on), scale);
        self.queue(&changed)
    }

    /// Draw what the output called `name` shows and queue the frame. Whether there was anything new to show.
    pub(crate) fn draw(
        &mut self,
        art: &mut Artwork,
        state: &State,
        name: &str,
    ) -> Result<bool, CardError> {
        let rotation = state
            .output_named(name)
            .map_or(Rotation::Normal, |o| rotation_of(&o));
        self.lay(rotation.turned(self.full), rotation);
        let changed = self.canvas.draw(art, state, name);
        self.queue(&changed)
    }

    /// Queue the canvas, on which these parts changed.
    fn queue(&mut self, changed: &[Area]) -> Result<bool, CardError> {
        if changed.is_empty() && !self.owed {
            return Ok(false);
        }
        // Kept where showing it fails: the next try owes it still.
        self.owed = true;
        for b in &mut self.buffers {
            gather(&mut b.stale, changed);
        }
        let back = &mut self.buffers[self.back];
        back.copy(
            self.surface.device_fd(),
            &self.canvas,
            self.full,
            self.rotation,
        )
        .map_err(failed("filling a buffer"))?;
        let (w, h) = self.full;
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
        self.dark = false;
        self.back = 1 - self.back;
        Ok(true)
    }
}

fn size(mode: KmsMode) -> (i32, i32) {
    let (w, h) = mode.size();
    (w.into(), h.into())
}
