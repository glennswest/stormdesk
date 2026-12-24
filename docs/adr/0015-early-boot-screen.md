# ADR-0015: The boot screen in the initramfs is a program without a compositor

Status: Accepted

## Context
#82 wants the graphical boot screen from the first moment programs run. In the initramfs there are no
accounts, keymaps or login daemon, little room, and at first perhaps only the firmware's framebuffer. The
compositor and the greeter (ADR-0014) need more than that, and the change of the root directory takes their
files away.

## Decision
- **`stormdesk-early` draws the same window by itself**: the greeter's boot screen, with Slint's software
  renderer, into a dumb buffer per monitor, or into `/dev/fb0`. It has no input and no sockets to clients.
- **It is in the greeter's package**, and `early-files` copies it with its libraries and one font into an
  initramfs. It reads the font whole and opens `/run`, `/dev` and `/sys` at the start, so it outlives the root
  directory it came from.
- **`stormdesk-login` asks for the display** on an abstract socket, which needs no path that both see; only
  root is answered. `stormdesk-early` gives up the right to set the display but keeps its device open, because
  closing it would turn the monitor off. It ends once the monitor shows another picture.
- **The compositor then leaves the display as it is** (`STORMDESK_KEEP_DISPLAY`): it does not reset the device,
  takes the same monitor, CRTC and mode by the same code, and shows nothing until its first window is there.

## Consequences
- The initramfs grows by the program (10 MiB before it is packed), the C library and one font.
- The program has a Slint UI but no menu and no input, so no way to its own About view. It shows a part of the
  greeter, which follows it on the same display and has one (ADR-0002).
- A framebuffer with another order of colours than blue, green, red shows wrong colours until a driver comes.
