//! The scene drawn by a GPU: GBM buffers, EGL and OpenGL ES (ADR-0011).
#![forbid(unsafe_code)]

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Format, Fourcc};
use smithay::backend::drm::compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmNode};
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::render_elements;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::reexports::drm::control::{Mode as KmsMode, connector, crtc};
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};
use tracing::warn;

use super::{CardError, failed};
use crate::backend::gpu::{self, Gpu};
use crate::render::{Artwork, Picture};
use crate::scene::SceneItem;
use crate::state::State;

/// What an output shows where nothing is drawn: the screenshots' colour.
const EMPTY: [f32; 4] = [0.125, 0.125, 0.125, 1.0];

/// The buffer formats an output may use, best first.
const FORMATS: [Fourcc; 3] = [Fourcc::Argb8888, Fourcc::Xrgb8888, Fourcc::Abgr8888];

render_elements! {
    /// One thing drawn on an output.
    OutputElement<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Picture=MemoryRenderBufferRenderElement<GlesRenderer>,
}

type KmsCompositor =
    DrmCompositor<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

/// A display device's renderer.
pub(crate) struct Painter {
    gpu: Gpu,
    gbm: GbmDevice<DrmDeviceFd>,
}

impl Painter {
    pub(crate) fn open(fd: DrmDeviceFd) -> Result<Self, CardError> {
        let gbm = GbmDevice::new(fd).map_err(failed("buffers"))?;
        let gpu = gpu::open(gbm.clone()).map_err(failed("rendering"))?;
        Ok(Self { gpu, gbm })
    }

    /// Whether the CPU does the drawing.
    pub(crate) fn software(&self) -> bool {
        self.gpu.software
    }

    /// The device clients should draw with, where there is one.
    pub(crate) fn device(&self) -> Option<u64> {
        self.gpu.node.map(|n: DrmNode| n.dev_id())
    }

    /// The formats of clients' GPU buffers it draws from.
    pub(crate) fn formats(&self) -> Vec<Format> {
        self.gpu.renderer.dmabuf_formats().iter().copied().collect()
    }

    /// Take a client's GPU buffer.
    pub(crate) fn import(&mut self, dmabuf: &Dmabuf) -> Result<(), CardError> {
        self.gpu
            .renderer
            .import_dmabuf(dmabuf, None)
            .map_err(failed("a client's buffer"))?;
        dmabuf.set_node(self.gpu.node);
        Ok(())
    }

    /// Start showing `output` on the monitor at `connector`.
    pub(crate) fn screen(
        &self,
        drm: &mut DrmDevice,
        output: &Output,
        crtc: crtc::Handle,
        connector: connector::Handle,
        mode: KmsMode,
    ) -> Result<Screen, CardError> {
        let surface = drm
            .create_surface(crtc, mode, &[connector])
            .map_err(failed("setting the mode"))?;
        let formats: Vec<_> = self
            .gpu
            .renderer
            .egl_context()
            .dmabuf_render_formats()
            .iter()
            .copied()
            .collect();
        let kms = DrmCompositor::new(
            output,
            surface,
            None,
            GbmAllocator::new(
                self.gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            ),
            GbmFramebufferExporter::new(self.gbm.clone(), self.gpu.node),
            FORMATS,
            formats,
            drm.cursor_size(),
            Some(self.gbm.clone()),
        )
        .map_err(failed("its buffers"))?;
        Ok(Screen { kms })
    }
}

/// A monitor's frames.
pub(crate) struct Screen {
    kms: KmsCompositor,
}

impl Screen {
    pub(crate) fn use_mode(&mut self, mode: KmsMode) -> Result<(), CardError> {
        self.kms.use_mode(mode).map_err(failed("setting the mode"))
    }

    /// The frame queued last is on the monitor.
    pub(crate) fn shown(&mut self) -> Result<(), CardError> {
        self.kms
            .frame_submitted()
            .map(|_| ())
            .map_err(failed("after a frame"))
    }

    /// Someone else had the display: take it as it is now and draw everything.
    pub(crate) fn reset(&mut self) -> Result<(), CardError> {
        // A frame queued before may never have been shown.
        let _ = self.kms.frame_submitted();
        self.kms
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
        let renderer = &mut painter.gpu.renderer;
        let elements = elements(renderer, art, state, output);
        // A client's fullscreen buffer and the cursor may go to the display as they are. Overlay
        // planes are left alone: drivers differ too much in what they accept together.
        let flags =
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT;
        let empty = {
            let frame = self
                .kms
                .render_frame(renderer, &elements, EMPTY, flags)
                .map_err(failed("rendering"))?;
            if frame.needs_sync()
                && let PrimaryPlaneElement::Swapchain(e) = &frame.primary_element
            {
                // The device cannot wait for the drawing itself.
                let _ = e.sync.wait();
            }
            frame.is_empty
        };
        if empty {
            return Ok(false);
        }
        self.kms
            .queue_frame(())
            .map_err(failed("showing the frame"))?;
        Ok(true)
    }
}

/// What `output` shows, front to back, ready to draw.
fn elements(
    renderer: &mut GlesRenderer,
    art: &mut Artwork,
    state: &State,
    output: &Output,
) -> Vec<OutputElement> {
    let scale = output.current_scale().fractional_scale();
    let mut elements = Vec::new();
    for item in state.scene(&output.name()) {
        match item {
            SceneItem::Surface {
                surface,
                at,
                cursor,
            } => {
                let at: Point<i32, Physical> = at.to_f64().to_physical(scale).to_i32_round();
                let kind = if cursor {
                    Kind::Cursor
                } else {
                    Kind::Unspecified
                };
                elements.extend(render_elements_from_surface_tree::<_, OutputElement>(
                    renderer, &surface, at, scale, 1.0, kind,
                ));
            }
            SceneItem::Title { window, look, at } => {
                if let Some(bar) = art.title(state, window, look, scale) {
                    let at = at.to_f64();
                    elements.extend(element(&bar, renderer, at, scale, Kind::Unspecified));
                }
            }
            SceneItem::Cursor { icon, at } => {
                let (cursor, hotspot) = art.cursor(icon, scale);
                elements.extend(element(
                    &cursor,
                    renderer,
                    at - hotspot,
                    scale,
                    Kind::Cursor,
                ));
            }
        }
    }
    elements
}

/// `picture` with its top left at `at`, in logical pixels.
fn element(
    picture: &Picture,
    renderer: &mut GlesRenderer,
    at: Point<f64, Logical>,
    scale: f64,
    kind: Kind,
) -> Option<OutputElement> {
    let at: Point<i32, Physical> = at.to_physical(scale).to_i32_round();
    let whole = Size::<i32, Logical>::from(picture.pixels()).to_f64();
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        at.to_f64(),
        picture.buffer(),
        None,
        Some(Rectangle::from_size(whole)),
        Some(picture.size().into()),
        kind,
    )
    .map(OutputElement::from)
    .map_err(|e| warn!(%e, "uploading a picture"))
    .ok()
}
