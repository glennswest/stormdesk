# ADR-0011: The DRM/KMS backend draws with OpenGL ES, one renderer per display device

Status: Accepted, temporary: the C libraries here are for the first bring-up on Linux only

stormdesk is to be all Rust and to run on StormKernel. #83 replaces libseat, udev's library,
libinput, libxkbcommon, GBM and OpenGL ES with Rust: input from the kernel's event devices, virtual
terminals without a seat library, and software drawing into dumb buffers. Until that is proven by
the same `cargo xtask drm-test`, the C path stays; afterwards it is behind a feature, off by default.

## Context
ADR-0003 names DRM/KMS with GBM, libinput and libseat for bare metal. The headless and nested
backends compose in software (ADR-0010), which costs CPU in proportion to the output's size and
cannot read the GPU buffers clients draw into. `deny.toml` bans the `wayland-sys` features that load
the C Wayland client; its `server` feature was left for this backend to decide.

## Decision
- The backend (`stormdesk-compositor::drm`, `--backend drm`) uses Smithay's libseat session, udev,
  libinput, DRM and GBM support. libudev, libinput, libseat and libgbm are linked; EGL and OpenGL ES
  are loaded when it starts, so the other backends run without them.
- It draws with OpenGL ES through EGL on GBM. Where a device has no GPU, Mesa draws on the CPU
  behind the same interface, so there is one drawing path and no software renderer of our own.
- Every display device has its own renderer and drives its own connectors. Nothing is copied between
  devices; a client's GPU buffer is imported on the first device with a GPU.
- Clients hand over GPU buffers through linux-dmabuf, which needs no C Wayland library. The older
  EGL-bound buffers would need `wayland-sys`'s `server` feature, so they are not offered and the
  feature stays off.
- What an output shows is a list in stacking order made by the compositor's state
  (`State::scene`), which knows no renderer and is tested headless; the renderer only draws it.
- A client's buffer covering an output, and the cursor, may go to the display without being drawn.
  Overlay planes are not used: what drivers accept in combination differs too much.
- A monitor is known by its EDID's maker code, name and serial (COMP-015), read by our own parser
  of the base block. A library for the rest of EDID is not needed for that.
- `unsafe` is confined to `backend::gpu`: making the EGL display and the renderer.

## Consequences
- Building the compositor needs the development files of libudev, libinput, libseat and libgbm;
  running `--backend drm` needs libEGL, libGLESv2 and a seat manager (seatd or logind).
- Screenshots (`State::screenshot`) still compose in software and do not show windows whose clients
  draw into GPU buffers. Screen capture for users (SESS-007) has to go through the renderer.
- On a machine with several GPUs, a window drawn with the first is not shown on monitors of another
  where that one cannot read its buffer.
