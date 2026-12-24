# ADR-0012: The compositor's hardware layer is in Rust, down to the kernel

Status: Accepted (supersedes the drawing and library choices of ADR-0011; amends ADR-0003)

## Context
On a display device the compositor used six C libraries: libseat (the seat), libudev (finding
devices), libinput (input), libxkbcommon (keymaps), libgbm (buffers) and, loaded when it runs,
libEGL and libGLESv2 (drawing). stormdesk is to run on an image without them, and without logind or
udev (#81, #83). The owner decided on 2026-12-23 against Mesa: software drawing in Rust on every
machine, and later stormgpu. What the libraries do is a thin layer over kernel interfaces that are documented and stable.

## Decision
- **One implementation of each part is ours, in Rust, and is what we build and ship.** libseat,
  libudev and libinput stay behind features of `stormdesk-compositor`, off by default, to compare
  with: `c-seat`, `c-devices`, `c-input`, and `c-libs` for all. GBM, EGL and OpenGL ES are removed. `cargo xtask drm-test` runs the same
  checks on both builds, so the Rust one must do what the other does. `deny.toml` bans the libraries'
  bindings from the graph we ship.
- **Seat** (`seat`): the virtual terminal the compositor was started on (`XDG_VTNR` where it has no
  terminal of its own), in the kernel's process-controlled mode: a switch waits until the compositor
  has let go of the display and closed the input devices. A machine without virtual terminals has
  one seat that is always ours. Asked to end (SIGTERM, SIGINT, SIGHUP), the compositor gives the
  terminal back as a text terminal.
- **Device access**: devices are opened with the compositor's own rights. Its user is in the groups
  that own them (`video`, `input`), or whoever starts it arranges the same.
- **Devices** (`devices`): what there is comes from `/sys/class`, and changes from the kernel's
  messages (a netlink socket) and udev's repeats of them, which StormKernel's device manager
  serves too (stormkernel-devmgr#1). Where udev runs, a new device may be ours to open only a moment
  later, so opening it is tried for 5 seconds. udev's records are read, where there are any, for
  what only its rules know: the seat (`ID_SEAT`) and the output (`WL_OUTPUT`) a device belongs to.
- **Input** (`input`): the kernel's event devices, read directly. What a device is follows from what
  the kernel says it can do. Pointer acceleration, two-finger scrolling and clicks by the number of
  fingers are our own and simple (COMP-022).
- **Keymaps**: Smithay depends on the `xkbcommon` crate whatever its features, so this part has no
  feature: `vendor/xkbcommon` is a crate of ours with that name and the API Smithay uses, on `kbvm`,
  which `stormdesk-platform` uses already (ADR-0009). The keymaps are still the system's data files.
- **Drawing** (`display`): the CPU draws the scene into memory, only where it changed, and the
  changes are copied to the kernel's dumb buffers, two for each monitor, shown in turn. Every display
  device has these. Large changes are drawn in bands of rows on every processor (`rayon`), and rows
  blended by loops the compiler turns into SIMD. linux-dmabuf is not offered, so clients draw into
  shared memory.
- `unsafe` stays in `backend`: the ioctls of terminals and event devices (`backend::ioctl`) join the
  shared-memory reads.

## Consequences
- The compositor builds without development files of any C library, and `--backend drm` runs with
  none but the C runtime.
- **Drawing costs CPU** in proportion to what changes, and applications have no hardware 3D, until
  stormgpu brings both. Redrawing a whole 3840x2160 output with one layer took 2.7 ms opaque, 3.0 ms
  translucent and 7.5 ms stretched to twice its size (median of 20, release build, 8 threads on a
  build VM, 2026-12-23; the ignored test `speed` in `display/compose.rs`). The copy to the display's
  buffer comes on top and was not measured. A frame at 60 Hz is 16.7 ms.
- **Device rights are the user's, not the session's.** A user in `input` can read the keyboards from
  any of their processes, also while another session is shown; logind hands out devices to the
  session shown and revokes them. On an image with one user this is accepted. A machine with several
  should build `c-seat` until the session (#24) has a small device broker of its own.
- libinput's list of device quirks, tap-to-click, palm detection by size, gestures, tablets and
  lid switches have no counterpart. Tapping and per-device settings come with the settings pages.
- Hardware cursors and showing a client's buffer without drawing it are not used: the cursor is drawn.
