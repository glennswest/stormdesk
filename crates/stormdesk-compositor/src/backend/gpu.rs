//! Making the OpenGL ES renderer a display device draws with (ADR-0011).

use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::drm::{DrmDeviceFd, DrmNode};
use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::renderer::gles::{GlesError, GlesRenderer};

/// Why a device cannot draw.
#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("EGL: {0}")]
    Egl(#[from] smithay::backend::egl::Error),
    #[error("OpenGL ES: {0}")]
    Gles(#[from] GlesError),
}

/// A device's renderer and what it draws on.
#[derive(Debug)]
pub struct Gpu {
    pub renderer: GlesRenderer,
    /// The device clients should draw with; `None` where the CPU does the drawing.
    pub node: Option<DrmNode>,
    /// The CPU does the drawing.
    pub software: bool,
}

/// The renderer for the device behind `gbm`. It must be used on this thread only.
pub fn open(gbm: GbmDevice<DrmDeviceFd>) -> Result<Gpu, GpuError> {
    // SAFETY: `EGLDisplay::new` asks that nothing else terminates the EGL display behind it.
    // Only Smithay uses EGL in this process, and it counts the users of a display itself. The
    // display keeps `gbm` for as long as it lives.
    #[allow(unsafe_code)]
    let display = unsafe { EGLDisplay::new(gbm) }?;
    let device = EGLDevice::device_for_display(&display).ok();
    let software = device.as_ref().is_some_and(EGLDevice::is_software);
    let node = device.and_then(|d| d.try_get_render_node().ok().flatten());
    let context = EGLContext::new(&display)?;
    // SAFETY: `GlesRenderer::new` asks that the context is not current on another thread. It was
    // made on the line above, is moved into the renderer, and `GlesRenderer` is not `Send`.
    #[allow(unsafe_code)]
    let renderer = unsafe { GlesRenderer::new(context) }?;
    Ok(Gpu {
        renderer,
        node: if software { None } else { node },
        software,
    })
}
