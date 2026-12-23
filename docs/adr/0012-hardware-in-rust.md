# ADR-0012: The compositor's hardware layer is in Rust, down to the kernel

Status: Accepted (supersedes the drawing and library choices of ADR-0011; amends ADR-0003)

## Context
On a display device the compositor used six C libraries: libseat (the seat), libudev (finding
devices), libinput (input), libxkbcommon (keymaps), libgbm (buffers) and, loaded when it runs,
libEGL and libGLESv2 (drawing). stormdesk is to run on an image without them, and without logind or
udev (#81, #83). What they do is a thin layer over kernel interfaces that are documented and stable.

## Decision
- **One implementation of each part is ours, in Rust, and is what we build and ship.** The C library
  stays behind a feature of `stormdesk-compositor`, off by default, to compare with: `c-seat`,
  `c-devices`, `c-input`, `c-render`, and `c-libs` for all. `cargo xtask drm-test` runs the same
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
  messages (a netlink socket). Where udev runs, a new device may be ours to open only a moment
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
  device has these. Clients are not offered linux-dmabuf, so they draw into shared memory.
- `unsafe` stays in `backend`: the ioctls of terminals and event devices (`backend::ioctl`) join the
  shared-memory reads.

## Consequences
- The compositor builds without development files of any C library, and `--backend drm` runs with
  none but the C runtime.
- **Drawing costs CPU** in proportion to what changes, and clients that need a GPU draw without one.
  A renderer in Rust on the GPU is a later step (#83's second half of drawing); until then a machine
  where that matters can be built with `c-render`.
- **Device rights are the user's, not the session's.** A user in `input` can read the keyboards from
  any of their processes, also while another session is shown; logind hands out devices to the
  session shown and revokes them. On an image with one user this is accepted. A machine with several
  should build `c-seat` until the session (#24) has a small device broker of its own.
- libinput's list of device quirks, tap-to-click, palm detection by size, gestures, tablets and
  lid switches have no counterpart. Tapping and per-device settings come with the settings pages.
- Hardware cursors and showing a client's buffer without drawing are not used by our own drawing.
