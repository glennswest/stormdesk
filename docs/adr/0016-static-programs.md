# ADR-0016: The packaged programs are static

Status: Accepted; its choice of musl is replaced by ADR-0017

## Context
Owner, 2026-12-24: "No C or C related in base image. We are working to make the browser and desktop also
C-less." StormCOS Lite's images refuse shared libraries and programs that need a loader (stormcos-lite#50).
Our programs needed glibc's `libc.so.6`, `libm.so.6` and loader, and `libgcc_s.so.1`, for Rust's standard
library alone.

## Decision
- **The packages are built for `linux-musl`,** the target of the other Rust programs in Lite: one file each,
  without a loader or a library. `cargo xtask check-static` checks it before anything is packaged.
- **`drm-test` runs those programs** when it tests what ships. Its other run, with the C libraries (ADR-0012),
  the unit tests and the checks stay on the ordinary target.
- **No package asks for a C program.** `dbus-daemon` is no longer recommended; ours in Rust is ADR-0018.

## Consequences
- The packages install on an image without a C library, and the early boot screen brings no library along.
- musl is C as well, and so is the unwinder that comes with this target: both are inside each program now. #102 to
  #104 stay open for them.
- musl's memory allocator is slower than glibc's with many threads. Not measured here yet.
- A program cannot load a library while it runs. None of ours does.
- Where no message bus is installed, settings cannot be changed. (Until ADR-0018.)
