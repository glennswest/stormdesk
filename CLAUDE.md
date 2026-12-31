# Agent contract for stormdesk

You are working in the stormdesk monorepo. Read this whole file before any change.

## Source of truth

1. `specs/` defines behaviour. If a behaviour is not in a spec, do not build it — commit the spec change first (with its issue number; no PR, see Issue workflow).
2. `docs/adr/` defines architecture. Do not contradict an accepted ADR; propose a new one.
3. `PLAN.md` defines order. Work only on issues in the current phase unless told otherwise.

## Clean-room rules (hard)

- Never read, paste, port or paraphrase source code from any other desktop environment, window
  manager, shell or theme. Allowed inputs: our specs, public standards (Wayland protocol XML,
  freedesktop.org specifications, D-Bus interface definitions), and documentation of our own
  dependencies (Smithay, Slint, zbus, wasmtime, Servo).
- Never copy themes, icons, wallpapers, sounds or fonts from other projects. Assets are original or
  under a licence on the `deny.toml` allowlist, recorded in `assets/ATTRIBUTION.md`.
- Never use third-party product names or trademarks in crate names, identifiers, UI strings, docs or
  commit messages. Describe behaviour generically ("traditional desktop", "application menu").
  `cargo xtask ci` enforces a hashed denylist (`cargo xtask check-names`, also `scripts/check-names.sh`).

## Licensing

- Everything we write is MIT. Every new crate has `license = "MIT"` via the workspace.
- New dependencies must pass `cargo deny check`. Do not add licence exceptions without an ADR.
- Slint is used under its royalty-free licence, so stormdesk stays MIT (see ADR-0002): every program
  with a Slint UI keeps the About view with Slint's attribution reachable from its top-level menu,
  and nothing we ship exposes Slint's API. Do not add Slint as a
  dependency of `stormdesk-model`, `stormdesk-proto` or any daemon.

## Crate boundaries

- `stormdesk-model`: pure Rust, no UI toolkit, no I/O beyond what is injected. All logic with tests.
- `stormdesk-proto`: types and wire format only. Versioned; breaking changes bump `PROTO_VERSION`.
- `stormdesk-shell`, `stormdesk-settings`: thin Slint view layers over the model.
- `stormdesk-compositor`: owns all window policy. The shell asks; the compositor decides.
- Daemons: zbus, async (tokio), no UI dependencies.

## Engineering rules

- `#![forbid(unsafe_code)]` everywhere except where an ADR allows it (compositor FFI edges).
- No `unwrap()`/`expect()` outside tests and `main` start-up.
- Errors: `thiserror` in libraries, `anyhow` in binaries. Logging: `tracing`.
- Every issue's acceptance criteria become tests. Model logic: unit tests. Compositor: headless tests
  with `stormdesk_compositor::headless::Headless` and real Wayland clients. UI: render with Slint's software renderer and drive input through it, as the layer-shell and fallback-panel tests do.
- `cargo xtask ci` is the build (stormcentral's `sc-build` runs it on a fresh build VM; there is no GitHub Actions). It runs **once per batch, after the code**, and it never blocks a push or the batch: a failure comes back as a `build-failure` issue, fixed first in the next batch.

## Issue workflow (stormcentral fleet rules, owner 2026-12-16)

These override anything above that says branch, PR or green CI first.

- **Push to `main`, routinely.** Commit and push after every logical unit of work, and **at least every hour** while coding (a `WIP: <date time CT> — <what>` commit on `wip/<lane>-…` when mid-task; merged to main at the batch's end). The checkout is ephemeral: only what is pushed exists. No feature branches held for review, no PR gate; a spec change is a commit on `main` with its issue number, in the same push as the code that needs it.
- **Code first, build and test second.** Work every issue of the batch to code-complete, then one `sc-build` for the batch and one test round. The build and its tests are validation that runs after the batch; they never block it and never gate a push. Never fix→build→test one line at a time.
- One issue per commit where it can be; the message names the issue (`feat(shell): panel zone layout (#12)`).
- Reviewer role checks the same things as before: spec conformance, clean-room rules, licence, boundaries, tests.

## Work plan

Version 0.1.0 (pre-release). Build: `sc-build scripts/build.sh` (installs cargo-deny, runs
`cargo xtask ci`).
After a batch's build, publish: `packaging/build-and-publish.sh TOKEN_FILE CA_FILE` runs the same
checks on a build VM (`scripts/release.sh`), then uploads the RPMs to stream `dev` of forge's
`stormdesk` channel (#80). `packaging/prove_install.py` installs them on a live system in QEMU.

- Done, Phase 0 / E0 (2026-12-16): #2 cargo-deny policy (ADR-0008), #1 xtask, #4 in-compositor
  Slint fallback (docs/spikes/0002), #3 layer-shell panel (docs/spikes/0001), #5 headless harness.
- Done (2026-12-16): review findings #50, #51 (settingsd), #52 (desktop-entry locales).
- Done (2026-12-16): #54 (session binary and file removed until #24), #55 (notifyd capabilities
  and expiry), #56 (shell follows settingsd; schema trimmed to applied keys), #57 (rejected user
  file moved aside), #58 (compositor socket, handshake, peer check; compositor launches the shell).
- Ships as three RPMs (`stormdesk`, `stormdesk-greeter`, `stormdesk-terminal`; #80, waiting for forge) and a
  `desktop` image recipe (`docs/image.md`, not booted yet); no image is built from them yet.
- Done (2026-12-16): #63 (panel on the left or right edge, vertical layout).
- Done (2026-12-16): #10 (click-to-focus, raising, activation tokens), #11 (move, resize,
  maximize, minimize), with input fed through `State` until #6 brings real devices; #12
  (COMP-009-a headless test), #13 (COMP-010-a; maximized windows follow exclusive zones).
- Done (2026-12-16): #65 fontconfig half: fontique vendored with a Rust font configuration
  backend (`vendor/fontique/VENDORED.md`, ADR-0008); #66 reviews it against upstream. The
  Wayland client C (Slint's winit backend) is still in the graph.
- Done (2026-12-16): #65 Wayland half. `stormdesk-platform` (ADR-0009) replaces Slint's
  winit backend; the apps switch once its gap issues are done, and deny.toml then bans
  wayland-sys's C features. Gaps done (2026-12-16): #69 clipboard (COMP-016), #70 input methods
  (COMP-017), #71 window frame (COMP-018), #72 fractional scale and touch (COMP-019), #73 image
  cursors and drag-and-drop (COMP-020). Done (2026-12-16): the apps run on the platform, winit gone, wayland-sys's C features
  banned (#65); #75 (only the launched input method), #76 (cursor theme fallback), #77 (title text
  in the frame).
  Owner 2026-12-16: the platform works and is tested before multi-monitor.
- Done (2026-12-17): #7 multi-output (COMP-002, COMP-015): outputs added and removed while
  running, arrangement files (user, administrator, side by side), pointer across shared edges,
  windows between outputs and back on after changes, per-output usable area and scale, the
  panel at its output's scale on the primary.
- Done (2026-12-17): #37 theme tokens (THEME-001, THEME-002): eight accent presets, custom accent
  fitting, elevation shadows, WCAG pair test. Selecting an accent waits for the Appearance page.
- Done (2026-12-17): #67 a panel per output (PANEL-010); #43 Displays page (SET-006) over
  wlr-output-management, writing `displays.toml`, which the compositor reads again on change.
- Done (2026-12-17): #38 token widgets and the toolkit-widget check (THEME-003); #8 server-side
  title bars (COMP-003); #39 GTK/Qt colour exports and the settings portal backend (THEME-004);
  #40 original icon and cursor themes (THEME-005, THEME-006), the cursors drawn by
  `cargo xtask cursors`.
- Done (2026-12-17): #59 (protocol errors for two requests Smithay 0.7.0 panics on), #20
  desktop-entry resolution (WLIST-010), #21 window list on the compositor's windows (feed and
  requests on the private socket, pins, order, menu, middle click, drag), #22 urgency, #23 panel
  keyboard (Super+Alt+P; Super opening the menu comes with #28). #24 (session) waits for #6.
- Done (2026-12-17): #6 nested half: `--backend nested` (ADR-0010 replaces winit, which the
  wayland-sys bans rule out). #6 stays open for DRM/KMS, moved behind buildbox2#69 (udev, libinput,
  libseat and gbm development packages on the build VM). #25 (logout) waits for #24, which waits
  for #6.
- Done (2026-12-23): #6 DRM/KMS half: `--backend drm` (ADR-0011), virtual terminals (COMP-021),
  popups and cursors drawn. `cargo xtask drm-test` runs it on a display in a QEMU guest, in ci.
- Done (2026-12-23): #83 the hardware layer in Rust (ADR-0012, COMP-022): seat, devices, input,
  keymaps, software drawing. libseat, libudev and libinput are the compositor's `c-*` features, off by
  default; `drm-test` runs both builds. GBM, EGL and OpenGL ES are gone (owner: no Mesa); a GPU
  path comes from stormgpu.
- Done (2026-12-23): #84 Slint under its royalty-free licence (ADR-0002); About views in the shell
  (MENU-012) and settings (SET-007); `cargo xtask licences` after a dependency change.
- Owner, 2026-12-23: no Mesa. All drawing is Rust software rendering (SIMD, threads, damage
  tracking); GBM, EGL and OpenGL ES are removed in #83; a GPU path comes later from stormgpu.
- Done (2026-12-23): #24 session (systemd user units, or its own supervision); on main
  with the terminal, greeter and login (ADR-0013) and the package recipe (#80 publishes them).
- Done (2026-12-23): #25 logout, with the list of windows that block it (SESS-004).
- Done (2026-12-23): the look's first half (#81): background (THEME-008), window shadows, round title
  bars, the colour scheme in title bars (COMP-024); #88 (an output that has just gone can be bound).
- Done (2026-12-23): the application menu (#26, #27, #28), also by Super. Icons in the menu and on the
  panel (THEME-005, #81) are done; so is the light and dark switch (SET-008,
  THEME-009). The Panel page (SET-009) and wider panel buttons (WLIST-011)
  are done. So are the fades (#34, COMP-013); workspaces' slide (WS-003) waits for #31. Not in it yet: desktop actions (#29), lock and shut down.
- Done (2026-12-24): `drm-test` goes from the greeter into a session and back as #81's proof does
  (LOGIN-009-a); it found that the greeter could not start under an init that runs `stormdesk-login` as a service.
- Done (2026-12-31): #82, the boot screen as tabs of `stormdesk-login --tabs` (specs/boot.md, ADR-0014), with `stormdesk-early` (ADR-0015) from the
  initramfs on. Proven with 930d9e8 in Lite's desktop image on pve VMs, StormKernel and Linux (`packaging/prove_on_pve.py`, disks of sc-build-f7b75329cc):
  a failure, the log, a second login, the login by itself, no black picture between. Those boots also found #151 (done): a program of ours ended when
  the compositor was too busy to read. Not published until the Go has upgraded. Lite has to take `packaging/lite-boot-screen.patch`
  (stormcos-lite#107). #95 (the log can be read before a login) is the owner's.
- Code complete, install not proven (label `code-complete`): #80. Published (2026-12-25): the RPMs of ad167ec (with the fixes of #108 and #104), static and without C (ADR-0016, ADR-0017), are in stream `dev` of forge's `stormdesk` channel, checked by metadata, checksum and signature.
  Left: the StormCOS Lite session runs `packaging/prove_install.py` on its live ISO, which has no C runtime
  (stormcos-lite#50). stormdnf#24, which it waited for, is done (28ba805); #80 closes when it
  passes. Then the `desktop` image. A plain `yum install stormdesk` also needs the fonts and keyboard data in a
  channel that is on by default (stormstar#32).
- Done (2026-12-24): the unit in the greeter's package (BOOT-008), `Terminal=true` (MENU-013), the image's
  recipe (`docs/image.md`), all in the RPMs of 89d5542.
- Done (2026-12-24): #97 (login leaves the runtime directory of the user's other sessions alone).
- Done (2026-12-24): #98 (the theme's typeface in every window), #100 (the pointer where it is from the start).
- Owner, 2026-12-24: no C in the base image, the browser or the desktop. The packaged programs are static and
  linked with stormrt, the C library in Rust (ADR-0017, `scripts/stormrt.version`; #102 to #105 done), without link-time
  optimisation, as no panic could be caught with it (stormrt#12). What is left
  here is not shipped: the compositor's `c-*` features (#107).
- Done and published (2026-12-25, ab36380): #106, the message bus in Rust: `stormdesk-bus`, busd in a program of ours (ADR-0018),
  started by a session that is given no bus. It starts no services by name.
- Done (2026-12-25), also seen on StormKernel in QEMU: #108, clock reads on a kernel whose vDSO has no clock
  (COMP-001-c): rustix makes the system call, by a feature in the workspace's `Cargo.toml`. Do not use `rustix::param`.
- Done (2026-12-30): #81, the first usable desktop: StormCOS Lite's `desktop` image with f9e539e's packages on a pve VM, on StormKernel and
  Linux: boot screen, login, menu, terminal, `uname -a`, logout (`packaging/prove_on_pve.py`, disks of sc-build-dd0aa62821). Not published
  until the Go has upgraded. Open from it: #137 and #148, a right password refused once on StormKernel in QEMU; the cause is not known.
- Code complete, not seen on server1's screen: #109, the simple look: login card without the boot screen's tabs, menu with
  favourites and Shut down at its left, Settings as tiles. The accent stays green (owner). Tested in QEMU at 1024 × 768,
  1280 × 800 and 1920 × 1080 (2026-12-28; pictures in `docs/screens`). Published with 62d5e90. The tray is #18, the clock's calendar #17 and #117.
  Built and tested again (2026-12-30, d27370d, with 9c8e7cf's icons in the menu's chosen row, which is not published); pictures renewed. The login's clock counts the hours
  as the desktop's does (28736ef, built and tested 2026-12-30, not published). Left: server1's screen (asked for with
  `stormcentral wait-hardware`), the Screenbook (stormcentral#2549).
- Code complete, waiting for the Dell's screen (C2NR0Q2, asked for with `stormcentral wait-hardware`): #120, the operating system's name and
  logo (os-release, THEME-010) on the boot screen, the login, in the menu and in About. Seen in Lite's desktop image on pve VMs, StormKernel and
  Linux (2026-12-31, `packaging/prove_on_pve.py`, boot `about`, disks of sc-build-93eefb4db0). The test guest's are in `xtask/os`.
- Published (2026-12-28), not seen on the Go: the RPMs of 62d5e90 in stream `dev`, with #109, #120, #124 (the terminal's cursor),
  #125 (the scale from the monitor's size, the pointer), #126 (the packages' modes, done) and #131 (P0: the login is also
  `display-manager.service`, by a link in the greeter's package; `packaging/prove_alias.sh` with rustysd). Tested in QEMU at 1800 × 1200. #131 is done: status and restart by that name
  seen in StormCOS Lite's desktop image on StormKernel and Linux (2026-12-30, faef683, `packaging/prove_on_lite.sh`).
- Done (2026-12-30, 96924e4), not published until the Go has upgraded: #146 (P0), a login with a password goes through PAM (ADR-0020, LOGIN-016).
  Proven with Lite's real `pam-session` in its desktop image on StormKernel and Linux in QEMU (b80c84d, sc-build-9c7a956b64,
  `packaging/prove_on_lite.sh`). It needs `lite-pam-session` 0.1.0-20261230085634 or newer, which is in `appstream-dev`.
- Published (2026-12-28, 32278c8), proven on StormKernel in QEMU by the stormcos-lite session, not seen on the Go: #132, the
  automatic login (ADR-0019, LOGIN-013 to LOGIN-015, SET-010), through the system's `pam-session`. `lite-desktop` in
  `appstream-dev` brings it to the Go and writes `login.conf` there.
- Published (2026-12-29, 5321430), not seen on the Go, which waits for the Lite session's upgrade test: `login.conf` left out of the packages, as
  stormdnf resets it at an upgrade (#132, stormdnf#15; the Go skips 32278c8), #129's first half (Mouse & Touchpad page, tapping, the size of text; left: fonts,
  rotation, high contrast; the settings as a command are on `main`, without the monitors') and #130's (Super+P; the choice on the Displays page and
  remembering it are published since 2026-12-29, bb558f3; the sign of the way chosen is on `main`,
  dragging by a tap is #91's and on `main`). The private protocol is version 9.
- Proven on StormKernel in QEMU by the stormcos-lite session (2026-12-29): the upgrade from the Go's version to bb558f3 keeps the
  automatic login (#132). The Go itself has not upgraded yet; nothing newer is published until it has.
- Built and tested (2026-12-29, after bb558f3), to be published once the Go has upgraded: the Displays page in large
  text (#130) and the boot screen that waits for a slow greeter (#135). Built and tested with them (not yet by hand:
  `stormdesk-settings get` and `set` against a running settingsd, dragging on a real touchpad): dragging by a tap (#91), Super+P's
  sign (#130), `stormdesk-settings get`, `set` and `list`, the 96 px pointer, Ctrl shows the
  pointer (COMP-028, private protocol 10: a new session after the upgrade), Settings' rows scroll (#129). Open: #137, a password typed early was lost once in a slow build.
- Built and tested with them (2026-12-29, 3422cce): high contrast (THEME-007, also in the exports and the portal), the Accessibility
  page (SET-013), `stormdesk-settings get` and `set` in `drm-test` (SET-012-b), the picture turned (COMP-029), windows made to
  fit their monitor, the monitors as a command (SET-014). The fonts to choose (THEME-013), and
  #117's calendar and Date & Time page (PANEL-003, SET-015) are built and tested with them
  (927ef81), with #134's Firewall page (SET-016; not against the real firewall; the zone a new Wi-Fi network joins with is not in
  it). That has zbus 5.19.2 and 6.10.0 (RUSTSEC-2026-0740, -0741), which the published bb558f3 has not: publish soon after
  the Go's upgrade. Built and tested (54f845a), not
  published: `stormdesk-open` (#136, SESS-010; no link named `xdg-open` in our packages). #145 (the keyboard after a window closes) and #18 (the
  tray needs a bus name that check-names refuses) wait for the owner. Left of #129: other toolkits' text size, how letters are smoothed, the Go.
- Done (2026-12-31, 53175ec, sc-build-a63ba55bf7), not published until the Go has upgraded: #117. The Date & Time page works against
  Lite's real time service on pve VMs, StormKernel and Linux (`packaging/prove_on_pve.py`, boots `zone` and `by-hand`, disks of
  sc-build-93eefb4db0). It is also a plugin of `stormsettings` (SET-017, ADR-0021), opened from the calendar in the real app (boot
  `plugin`, StormKernel). No image has that app: it does not link with stormrt yet (stormsettings#4). Our other pages as plugins are #118.
- Owner, 2026-12-28: "Like updates to be fedora packages. So we can fix things on the fly": fixes ship as RPMs in stream
  `dev`, not as a new image.
- Owner, 2026-12-25: everything but the working screen (#81) is paused, but for #106's bus, which
  goes into StormCOS Lite: the RPMs of cec65d9, with
  the login's size on a display that comes late (COMP-023-b), are in stream `dev`.
