# Changelog

## [Unreleased]

### 2026-12-29 (tapping, a sign, a command)
- **feat:** tap, then touch again and move: the touchpad drags. Two taps are a double click (#91, COMP-026).
- **feat:** Super+P says in the middle of the screen which way the monitors are used now (#130, COMP-027).
- **feat:** `stormdesk-settings list`, `get KEY` and `set KEY VALUE` for scripts and ssh (#129, SET-012).
- **feat:** Ctrl by itself shows where the pointer is, where that is chosen under Mouse & Touchpad (#129, COMP-028). The
  private protocol is version 10: an upgrade needs a new session.
- **fix:** the pages of Settings scroll where large text leaves no room for all rows (#129, SET-011).
- **feat:** high contrast, light and dark, for every window of the desktop and for other programs that ask the portal
  (#129, THEME-007), and an Accessibility page with one-touch switches (SET-013).
- **feat:** the picture can be turned left, right or upside down, on the Displays page (#129, COMP-029).
- **feat:** `stormdesk-settings monitors` and `monitor NAME scale=1.5 rotation=left …` change monitors from a shell (#129, SET-014).
- **feat:** the font of the desktop and that of the terminal can be chosen on the Appearance page (#129, THEME-013, TERM-011).
- **security:** zbus 5.19.2 and 6.10.0, zvariant 5.15.2 (RUSTSEC-2026-0740, RUSTSEC-2026-0741): a message on the bus could end a program's connection, stop the program or use up its memory.
- **feat:** `stormdesk-open` opens a file or a URL with its default application (#136, SESS-010).
- **feat:** a click on the clock opens a calendar; the clock counts 24 hours or twice 12 (#17, #117, PANEL-003).
- **feat:** a Firewall page: on and off, each network's zone, what it can reach, ports, blocking all traffic (#134, SET-016).
- **feat:** a Date & Time page: time zone, time from the network, the clock by hand, over the system's time service (#117, SET-015).
- **feat:** the Date & Time page is also a plugin of the `stormsettings` app, which the calendar's button opens where it is
  installed (#117, SET-017, ADR-0021).
- **test:** `packaging/prove_on_pve.py` changes the time zone and sets the clock on the Date & Time page, against StormCOS Lite's own time
  service (#117).
- **fix:** a window that no longer fits after its monitor was turned, scaled or unplugged is made smaller (#129, COMP-002).
- **feat:** the pointer can be huge, 96 pixels (#129, THEME-011).
- **fix:** an icon in the accent's colour is seen in the menu's chosen row (#109).
- **feat:** a login with a password goes through PAM where the system has `pam-session`, so the rules in `/etc/pam.d` count
  at the display too. The service is `stormdesk`. A password that has to be changed is said to be (#146, ADR-0020).
- **test:** `packaging/prove_on_lite.sh` puts a commit's packages in StormCOS Lite's desktop image and proves the login there, on
  StormKernel and Linux: `display-manager` by `systemctl` (#131) and the rules of PAM (#146).
- **test:** `packaging/prove_on_pve.py` boots that image on a pve VM, on both kernels: login, menu, terminal with `uname -a`,
  logout, with a picture of each (#81).
- **test:** the same proof with the boot screen in Lite's initramfs (`packaging/lite-boot-screen.patch`), the log, the second
  login, and the change to the login by itself on a machine with a network card (#82).
- **fix:** a program, the panel or the login no longer ends when the compositor is too busy to read what it sends (#151).
- **fix:** the display is not black for a moment, or for seconds on a busy machine, between the boot screen and the login or the
  desktop of an automatic login (#82, BOOT-010).
- **fix:** the log on the boot screen's second tab shows no leftovers of colours, and a message that init writes to the kernel's log and
  the journal once. Our programs write colours only to a terminal (#82, BOOT-006, BOOT-007).
- **fix:** the login's clock counts the hours as the desktop's does: 3:20 PM where the machine's language writes it so (#109, #117).

### 2026-12-29 (from the boot screen to the login)
- **fix:** the boot screen stays until the login is there, also on a machine that takes longer than 5 seconds for it. The
  desktop's bare background showed between (#135, BOOT-010).

### 2026-12-29 (displays in large text)
- **fix:** the Displays page's buttons stay on a small screen in every size of text: the drawing of the monitors gives way
  (#129, #130).

### 2026-12-29 (screens, remembered)
- **feat:** Settings, Displays has the choice that Super+P makes: extend, mirror, external only or built-in only, with 15
  seconds to keep it. Both are remembered for these monitors (#130, COMP-027, SET-006).
- **fix:** on the Displays page, the resolution and scale shown follow the chosen monitor after one was changed.

### 2026-12-28 (login.conf)
- **fix:** an upgrade of `stormdesk-greeter` leaves `/etc/stormdesk/login.conf` alone: the package has it no more, as
  stormdnf does not keep changed configuration files yet. Coming from 0.1.0-20261229024748.g32278c833800, the one
  package that had it, set the automatic login again after the upgrade (#132).

### 2026-12-28 (external displays)
- **feat:** Super+P goes through the ways to use a second screen: extend, mirror, only the external one, only the
  machine's own (#130, COMP-027).

### 2026-12-28 (text size)
- **feat:** the size of text is a choice on the Appearance page, for the whole desktop at once, and for the terminal
  besides (#129, THEME-012, TERM-012).

### 2026-12-28 (mouse and touchpad)
- **feat:** a touch of the touchpad clicks: one finger left, two right, three middle (#91, #129, COMP-026).
- **feat:** Settings has a Mouse & Touchpad page: speeds, acceleration, left-handed, tapping, which way two fingers
  scroll, and the pointer's size, which was on the Appearance page. The private protocol is version 9.

### 2026-12-28 (automatic login)
- **feat:** a user can be logged in when the machine starts, without a password that is stored or asked for:
  `/etc/stormdesk/login.conf`, `stormdesk-login --automatic NAME|off`, and a switch on the new Users page of Settings,
  which asks for the password of who changes it (#132, ADR-0019). After a logout the login shows. The greeter's
  package needs `pam-session` from the system.

### 2026-12-28 (display-manager)
- **feat:** the login is also `display-manager.service`: `systemctl status display-manager` and
  `systemctl restart display-manager` work once the package `stormdesk-greeter` is installed (#131, BOOT-008).

### 2026-12-28 (small screens with many pixels)
- **feat:** a monitor starts at a scale that suits its size: a 10 inch screen of 1800 × 1200 is drawn twice as large, from
  the boot screen on. Settings, Displays still changes it, for each set of monitors (#125, COMP-025).
- **change:** the pointer is black with a white edge and a third larger, and follows the scale; its size is a choice on
  the Appearance page (#125, THEME-006, THEME-011). The private protocol is version 8, so restart the machine after the
  upgrade: the login that runs does not know the new greeter.
- **fix:** the terminal's cursor is where the text goes. On a system without a font configuration the terminal took the
  first font it found for its monospace one, and drew the cursor far to the right of the text (#124, TERM-011).
- **fix:** a new window that is larger than the space above the panel is made to fit (COMP-004).
- **fix:** the packages' icons and cursors can be read by every user, not only by root (#126).

### 2026-12-28 (the operating system's name and logo)
- **change:** the boot screen, the login and About say what operating system this is, with its logo, from
  `/etc/os-release`: "StormCOS Lite" there, not "stormdesk". The menu has "About StormCOS Lite", and the desktop's own
  version is inside. "stormdesk" shows only where the file has no name (#120, THEME-010).
- **feat:** `early-files` puts the name and the logo into the initramfs.

### 2026-12-28 (the simpler look, tested)
- **security:** zbus 5.19.1 and 6.9.0: a message with an unknown header field no longer cuts a program off from the
  message bus (RUSTSEC-2026-0724).
- **fix:** the application menu's height no longer depends on itself, which Slint warned about (#109).
- **test:** `drm-test` goes from the login through the menu, the terminal and Settings, and shuts down, at 1024 × 768 and
  1920 × 1080 as well as 1280 × 800 (#109).

### 2026-12-26 (a simpler login, menu and settings)
- **feat:** the login is a card in the middle of the desktop's background: the user, the password and one button, with
  the keyboard layout, the time and the power button in a bar along the foot. The boot screen's tabs are no longer on
  it; they stay on the boot screen and the log, and Ctrl+Alt+F1 to F6 work as before (#109, LOGIN-001, BOOT-001).
- **feat:** Shut down and Restart in the application menu, asked about once more, where `stormdesk-login` started the
  session (SESS-005). The private protocol is version 7.
- **change:** the application menu has the favourites and the ways to leave down its left side and icons on its
  categories; the menu button has stormdesk's mark; the title of a wide window is in the middle of its title bar.
- **change:** Settings opens on a tile for each page. Pages with nothing in them are gone until they have something.
- **feat:** 14 icons for the menu's categories, logging out and shutting down.

### 2026-12-25 (the login fits a display that comes late)
- **change:** every program logs what happens, not only errors, unless `RUST_LOG` says otherwise: the journal shows when
  a display was found and its mode set (#81).
- **fix:** a window that asked to be fullscreen or maximized before there was a monitor fills the one that comes. The
  login stayed at 1280 × 800 on a smaller or larger display whose driver was ready after it (#81, COMP-023-b).

### 2026-12-25 (a message bus in Rust)
- **feat:** `stormdesk-bus`, the message bus of a session that is given none, in place of `dbus-daemon`, which is C. So
  settings can be changed on images without C (#106, SESS-008, ADR-0018). It is in the package `stormdesk`.
- **change:** the session tells a bus it was given about its environment itself, without
  `dbus-update-activation-environment`.

### 2026-12-25 (panics are caught again)
- **fix:** a panic in one task or thread no longer ends the whole program. It did in the packages of 6c4ee5b and
  a7ccde3, where stormrt met link-time optimisation, which is off now (#104).
- **test:** the release build runs a program that panics, built as what ships, before it packages.

### 2026-12-25 (a kernel without a clock in its vDSO)
- **fix:** the compositor no longer ends at its first clock read, for input or at the start of a drag, on a kernel whose
  vDSO has no clock in it, as StormKernel's with its random module (#108, COMP-001-c). It asks the kernel instead.

### 2026-12-25 (no C in the programs)
- **change:** what we ship is linked with stormrt, the C library in Rust, in place of musl (ADR-0017): no C library,
  C maths or C unwinder is in the programs any more (#102 to #104). `scripts/stormrt.version` pins it.
- **perf:** the desktop's background is drawn without an exponential for each pixel (#103).
- **test:** `cargo run --release -p stormdesk-greeter --example draw_time` measures drawing a 4K screen.
- **change:** the list of third-party crates has those of stormrt, as they are in every program.

### 2026-12-25 (the early boot screen on every monitor)
- **fix:** `stormdesk-early` draws on a monitor that is connected after the first one, and stops for one that is taken
  away; before, it looked for monitors only while a display device had none (BOOT-009, #82).
- **test:** `drm-test` runs it on two display devices, and from UEFI firmware's framebuffer to the display's own driver;
  a unit test runs it on `/dev/fb0`, which Fedora's kernel no longer has.

### 2026-12-24 (no C library needed)
- **change:** the packaged programs are static, for images without a C library (ADR-0016). `drm-test` runs them so, and
  `cargo xtask check-static` refuses a program that needs a library or a loader.
- **fix:** the packages no longer ask for `rtld(GNU_HASH)`, which only glibc provides, and packaging stops when one asks
  for a C library.
- **change:** `stormdesk` no longer recommends `dbus-daemon`, which is C. Without a message bus settings cannot be
  changed; one in Rust is #106.

### 2026-12-24 (for the first screenshots, #81)
- **fix:** every window, title and boot screen uses the theme's typeface, Noto Sans. The list of families it had was
  taken for one name, so the system's default showed (#98, THEME-001).
- **fix:** on a virtual machine the pointer shows where it is from the start, not in the corner until it moves (#100, COMP-022).

### 2026-12-24 (documentation refresh)
- **docs:** README brought up to the code since 2026-12-16: the application menu, Appearance and Panel pages,
  `appearance.reduce-motion`, the terminal, login, greeter, early boot screen and session, the RPMs and
  how they are published, the programs' options and the private sockets. CLAUDE.md no longer says nothing ships.

### 2026-12-23 (hardware layer in Rust)
- **feat:** the DRM/KMS backend needs no C library (#83, ADR-0012). The seat is the virtual terminal
  itself, without libseat or logind; devices are found in `/sys` and through the kernel's messages,
  without udev; input is read from the kernel's event devices, without libinput (COMP-022: mice,
  touchpads, keyboards with their lights, touch screens); keymaps are read in Rust
  (`vendor/xkbcommon`, on kbvm); the CPU draws what changed into the kernel's dumb buffers, without
  GBM, EGL or OpenGL ES, on every processor and with SIMD. libseat, libudev and libinput stay behind
  the features `c-seat`, `c-devices`, `c-input` and `c-libs`, off by default, to compare with.
- **change:** the compositor's user must be able to open the display and input devices (groups
  `video` and `input`).
- **remove:** drawing with GBM, EGL and OpenGL ES, and linux-dmabuf with it (owner, 2026-12-23: no
  Mesa). Hardware acceleration comes later from stormgpu.
- **feat:** asked to end, the compositor gives its virtual terminal back as text (COMP-021-c).
- **test:** `drm-test` runs on both builds, with the C libraries and without; `ci` lints each feature
  and `deny.toml` bans the libraries' bindings from what we ship.

### 2026-12-23 (first desktop, #81; not on an image yet)
- **feat:** `stormdesk-terminal`: a shell in a window, with scrollback, colours, selection, copy and
  paste (`specs/terminal.md`).
- **feat:** `stormdesk-login` and `stormdesk-greeter`: from a started machine to a user's session and
  back, with passwords checked in Rust against `/etc/shadow`, a wait after wrong ones, restart and
  shut down, and a choice of keyboard layout (`specs/login.md`, ADR-0013).
- **feat:** `stormdesk-session` starts and ends the desktop, with a message bus or without, its
  services as systemd user units where the user has a manager (SESS-001 to SESS-003, #24), and Log out in the panel's menu asks windows to close first (SESS-004).
- **feat:** windows can be fullscreen (COMP-023). Programs started from the panel take focus.
- **feat:** the panel's menu starts the terminal.
- **build:** RPM packages `stormdesk`, `stormdesk-greeter` and `stormdesk-terminal`
  (`packaging/build-rpm.sh`). `scripts/release.sh` makes them after every check has passed, and
  `packaging/publish.sh` uploads them to `dev` of forge's `stormdesk` channel (#80).
  `packaging/build-and-publish.sh` does both; `packaging/prove_install.py` tests the installation.
- **feat:** the application menu (#26, #27, #28): type to search, favourites, categories and apps, by
  pointer or keyboard; apps that are installed or removed are noticed within 2 s (`specs/app-menu.md`).
- **fix:** the greeter starts where init runs `stormdesk-login` as a service: the daemon no longer takes the
  terminal for itself (LOGIN-009, #81).
- **fix:** logging in and out leaves the runtime directory of the user's other sessions alone, and a session
  starts its own message bus where only the socket of a dead one is left (#97, LOGIN-008, SESS-002).
- **feat:** `stormdesk-early`: the boot screen from the initramfs on, which `stormdesk-login` takes over without the
  display going dark (#82, BOOT-009, BOOT-010, ADR-0015).
- **feat:** the greeter's package starts `stormdesk-login --tabs` with `graphical.target` (#81, BOOT-008), and
  apps with `Terminal=true` start in our terminal (MENU-013). `docs/image.md` has the desktop image's recipe.
- **feat:** `stormdesk-login --tabs`: a graphical boot screen with init's stages, the log, and four logins on
  virtual terminals 1 to 6 (#82, BOOT, ADR-0014). A user is logged in on one of them at a time (LOGIN-012).
  Protocol version 6.
- **fix:** the package recommends `dbus-daemon`, without which settings cannot be changed on a system with no
  service manager (SESS-002, #81).
- **test:** `cargo xtask drm-test` also logs in through the greeter, uses the terminal and logs out (LOGIN-009-a, #81).
- **feat:** windows and menus fade in and out in 150 ms, unless motion is reduced on the Appearance page
  (#34, COMP-013). The shell and the compositor speak protocol version 5.
- **feat:** the panel's edge, height and window list are set on the Panel page; each settings page shows
  only its own settings (#81, SET-009).
- **change:** window-list buttons are wider, and share the panel where there are many (WLIST-011).
- **feat:** the Appearance page switches the whole desktop between light and dark; the settings app and
  the terminal follow the scheme while they run (#81, SET-008, THEME-009, TERM-010).
- **feat:** apps show with their icons in the menu and on the panel, from our own theme or the one apps
  install theirs in (#81, THEME-005, WLIST-001).
- **fix:** a click on a menu that had opened under a pointer at rest was lost (#28, COMP-010-b).
- **fix:** unplugging a monitor could end programs that had just been told of it, the panel included
  (#88).
- **change:** the private protocol is version 4.
- **feat:** the desktop has a background of its own (THEME-008), windows have shadows and rounded title
  bars, and title bars follow the light or dark setting (COMP-024, #81).
- **fix:** after going to another virtual terminal and back, that terminal's text stayed on the
  display wherever nothing changed (COMP-021).
- **fix:** closing the list of windows that block a logout stays logged in; before, closing the last
  window later ended the session without warning (SESS-004, #25).
- **fix:** the panel reads its settings again when the settings service starts late or again, instead
  of staying at the defaults.
- **fix:** programs started from the panel no longer write into a pipe nobody reads.

### 2026-12-23 (licence)
- **fix:** after a window closed, a click did not reach the window under it until the pointer moved.
- **fix:** only the first stormdesk client had a working keyboard: the compositor gives all clients
  the same open keymap file, and the first read it to its end. Each now reads it from the start.
- **change:** Slint is used under its royalty-free licence instead of GPL-3.0-only, so stormdesk's
  programs are MIT like its source (#84, ADR-0002). `deny.toml` no longer allows the GPL for anything.
- **feat:** About stormdesk: a window from the panel's menu button (MENU-012) and the settings app's
  About page (SET-007), with Slint's attribution and the licence of every crate stormdesk links.
  The menu button, which did nothing, opens a menu with Settings and About.

### 2026-12-23 (DRM/KMS backend)
- **feat:** the DRM/KMS backend (COMP-001, #6, ADR-0011): `stormdesk-compositor --backend drm`
  runs on the seat's real monitors and input devices. Each connected monitor is an output, known by
  its EDID and added and removed as it is plugged in and out, on every display device; the display
  arrangement and the Displays page set its mode. Outputs are drawn with OpenGL ES, only when
  something changed, and clients' GPU buffers are taken through linux-dmabuf. Input comes from
  libinput: pointers, wheels and touchpad scrolling, keyboards with their lights, touch screens.
- **feat:** Ctrl+Alt+F1 to F12 go to another virtual terminal, and the desktop comes back as it was
  (COMP-021, #6).
- **feat:** the compositor draws and hit-tests clients' xdg popups, and draws input method popups,
  drag pictures, and named cursors from the cursor theme (on the DRM/KMS backend; screenshots and
  the nested backend do not show them yet).
- **test:** `cargo xtask drm-test` (part of `ci`) boots a QEMU guest, runs the compositor, the shell
  and a window on its display, and checks the display's picture, the pointer, a click, a key,
  another virtual terminal and back, and a second display device and its monitor coming and going
  (COMP-001-b, COMP-021-b).

### 2026-12-17 (nested backend)
- **feat:** the nested backend (COMP-001, #6, ADR-0010): `stormdesk-compositor --backend nested`
  runs inside another Wayland session, each output a window there, drawn in software into wl_shm
  buffers on the Rust Wayland client (no winit, EGL or C libraries). The host's pointer, wheel
  and keys reach the compositor; a window's new size is its output's mode; clients get frame
  callbacks; the cursor follows the client's named cursor through cursor-shape. The compositor
  gains wheel input (`State::pointer_axis`) and frame callbacks (`State::send_frames`). DRM/KMS
  waits for the build VM's libraries (buildbox2#69).

### 2026-12-17 (window list, panel keyboard, protocol guard)
- **fix:** two client requests that panic Smithay 0.7.0 (#59), a `wl_shm_pool.resize` to 0 or
  less and a `wl_subsurface.place_above`/`place_below` naming the subsurface itself, are answered
  with their protocol errors before Smithay sees them; headless tests send both.
- **feat:** desktop-entry resolution (WLIST-010, #20): `stormdesk-model::apps` reads the XDG data
  directories' entries by desktop-file ID and matches an app-id by ID, `StartupWMClass`, the ID's
  last part or the program; unknown app-ids get the generic icon and the window title. `Exec`
  lines are split and their field codes handled (`DesktopEntry::command`).
- **feat:** the window list on real windows (#21): the compositor sends the shell its windows over
  the private socket and carries out activate, minimize and close (`PROTO_VERSION` 2). Pinned and
  running apps share the strip with a running indicator (WLIST-002), a middle click starts a new
  instance (WLIST-004), a right click opens the app's menu as an overlay (WLIST-005), buttons drag
  to a new place (WLIST-008); pins and order persist in `$XDG_CONFIG_HOME/stormdesk/window-list.toml`.
- **feat:** urgency (WLIST-006, #22): an activation request without a good token marks its window
  urgent, shown on its button until it is focused.
- **feat:** panel keyboard navigation (PANEL-009, #23): Super+Alt+P gives the panel the keyboard;
  arrows, Enter, the menu key and Esc. stormdesk-platform's keyboard (`keys`) is public for it.

### 2026-12-17 (token widgets, title bars, colour exports, icons and cursors)
- **feat:** the theme's own Slint widgets (THEME-003, #38): `stormdesk-theme/ui/widgets.slint`
  (a button and a combo box drawn from the tokens), written beside `tokens.slint` for the shell,
  settings and compositor builds. The settings app uses them; `cargo xtask check-colours` also
  refuses imports of the toolkit's standard widgets.
- **feat:** server-side decorations (COMP-003, #8). The compositor offers xdg-decoration and
  draws a 32 px title bar above windows that leave their frame to it (the default): the title,
  then minimize, maximize (restore while maximized) and close, from the theme's tokens, active
  and hovered states included. A drag on the title moves the window, a double-click maximizes or
  restores it; the buttons use the compositor's own minimize, maximize and close. Window
  geometry, placement, maximize and resize count the bar. stormdesk-platform windows ask for it;
  a `no-frame` window asks for none.
- **feat:** GTK and Qt colour exports and the settings portal (THEME-004, #39). settingsd writes
  `gtk-3.0/gtk.css`, `gtk-4.0/gtk.css` and `stormdesk/qt-colors.conf` from the palette at start
  and on each colour-scheme change, never over a file the user wrote, and is the backend of
  `org.freedesktop.impl.portal.Settings` (`color-scheme`, `accent-color`, `SettingChanged`);
  the portal files are in `data/portal/`.
- **feat:** an original icon theme and cursor theme (THEME-005, THEME-006, #40) in
  `assets/icons/stormdesk`: 58 SVG icons by context, in the palette's colours, inheriting
  `hicolor`; every cursor-shape-v1 name as an Xcursor file at 24, 32 and 48 px, drawn by
  `cargo xtask cursors`. `ci` checks the icon theme (`check-icons`) and that the cursor files
  match their drawing (`check-cursors`); `cargo xtask icon-sheet` draws every icon on one sheet.
- **fix:** stormdesk-platform's cursor themes follow `XCURSOR_SIZE`, as documented.

### 2026-12-17 (a panel per monitor, Displays page)
- **feat:** a panel on every output (PANEL-010, #67), sized to it and drawn at its scale; one is
  added when an output appears and removed when it goes.
- **feat:** the Displays page (SET-006, #43): monitors drawn to scale and dragged into place
  (snapped edge to edge, the desktop kept in one piece), with a mode, refresh rate and scale each
  and a primary. Apply tries it out; it is reverted after 15 s unless kept. Keeping saves it for
  that set of monitors in `~/.config/stormdesk/displays.toml`; a new primary takes effect then.
- **feat:** the compositor offers wlr-output-management (version 3): each monitor's identity,
  modes, mode, position and scale, and applying a configuration of them (COMP-015, #43). It reads
  the arrangement files again when they change. Modes carry refresh rates; arrangements may save
  one (`refresh`, millihertz).
- **refactor:** the arrangements file format moved to `stormdesk-proto::displays`, shared by the
  compositor and the settings app.

### 2026-12-17 (theme tokens and contrast)
- **feat:** accent presets and custom accents (THEME-002, #37). `stormdesk-theme` has eight
  accent presets (teal, the default, blue, indigo, violet, magenta, red, orange, green), each with
  a light and a dark value, and takes any `#rrggbb` as a custom accent, darkened (light) or
  lightened (dark) by the smallest step that meets contrast. `palette(variant, accent)` gives the
  result; the focus ring follows the accent. Nothing selects an accent yet: the Appearance page
  and its settings key come with the settings app.
- **feat:** elevation shadows 0–3 for both variants (THEME-001), in the generated Slint `Tokens`
  as `shadow-offset-N`, `shadow-blur-N` and `shadow-color-N`.
- **test:** the WCAG 2.2 AA test covers every pair the palette is used in: primary and secondary
  text on surfaces 0–3, accent and status colours as text on surfaces 0–2, accent-text on accent
  (4.5:1), the focus ring on surfaces 0–3 (3:1), for both variants, all eight presets and a sweep
  of 4096 custom accents.
- **fix:** the light success colour (#276b2b) and the dark accent-text (#101113) changed so every
  pair meets AA; the light success was 4.2:1 on surface-2.

### 2026-12-17 (several monitors)
- **feat:** several outputs (COMP-002, #7). The compositor adds and removes monitors while it runs,
  each with its own mode, scale (fractional too), position, usable area and layer surfaces. The
  headless backend's `--size` takes a comma-separated list, e.g. `1920x1080,7680x4320@2`.
- **feat:** display arrangement (COMP-015, #7): the user's `~/.config/stormdesk/displays.toml`,
  else the administrator's `/etc/stormdesk/displays.toml`, else side by side. The pointer crosses
  shared edges and stops at outer ones; windows move between outputs, follow their output, and
  come back onto one when it is unplugged or its scale or mode leaves them outside.
- **feat:** every surface is told the scale of the output it is on; the shell's layer-shell panel
  draws at that scale (fractional-scale-v1 with a viewport) and stays on the primary output.

### 2026-12-16 (C-free Slint stack, input method gate, title text, cursor themes)
- **feat:** the settings app and the shell's window fallback run on stormdesk-platform (#65).
  Slint is built without its winit backend, GL renderer and own accessibility feature, so no C
  Wayland client is in the graph; `deny.toml` bans wayland-sys's `client`, `cursor`, `egl` and
  `dlopen` features. Both apps now need a Wayland session.
- **feat:** only the session's input method gets input-method-v2 (#75). The compositor's new
  `--input-method PROGRAM` launches it and restarts it like the shell; other clients are not
  offered the global. Text input stays open to every client.
- **feat:** the window frame's title bar shows the window's title (#77), in the theme's font and
  text colours, dimmer when the window is inactive.
- **feat:** where the compositor offers no cursor-shape-v1, stormdesk windows show named cursors
  from the user's cursor theme (`XCURSOR_THEME`, `XCURSOR_SIZE`), or a plain arrow of their own
  (#76).
- **fix:** the headless compositor's screenshots painted a window's surfaces top first, hiding
  subsurfaces under the ones below them; they paint bottom to top now.

### 2026-12-16 (window frame, scales, touch, cursors, drag-and-drop)
- **feat:** window frame (COMP-018, #71). Our compositor draws no decorations, so a
  stormdesk-platform window draws its own: borders that resize it, a title bar that moves it, and
  close, maximize and minimize buttons. The window's geometry includes the frame. The panel has
  none (`no-frame`). The title bar showed no title text then (#77).
- **feat:** fractional scale and touch (COMP-019, #72). The compositor tells every surface the
  output's scale (fractional-scale-v1) and shows it at its logical size through a viewport. The
  platform draws scale × logical pixels. The seat has a touch device, and taps reach Slint.
- **feat:** image cursors and drag-and-drop (COMP-020, #73). The compositor offers cursor-shape-v1
  and image cursors. The platform shows Slint's custom cursors as images. Slint DragAreas start a
  native drag over wl_data_device with text and file lists, and DropAreas take drops from any
  client. Cursors on compositors without cursor-shape-v1 are #76.
- **test:** the headless compositor captures its output as an image (`State::screenshot`). The
  platform's Wayland test saves four PNGs when `STORMDESK_SHOTS` names a directory.

### 2026-12-16 (input methods)
- **feat:** input methods (COMP-017, #70). The compositor offers text-input-v3 to apps and
  input-method-v2 to one input method at a time. stormdesk-platform enables text input for the
  focused Slint field. It sends the field's text (up to 4000 bytes around the cursor), the
  cursor rectangle and the content type (passwords hidden and sensitive). It applies what the
  input method composes, commits and deletes as Slint composition events.

### 2026-12-16 (clipboard)
- **feat:** clipboard and primary selection (COMP-016, #69). The compositor offers wl_data_device
  and primary selection to the client with keyboard focus. stormdesk-platform copies and pastes
  through both: Ctrl+C/Ctrl+V and select-to-copy, middle-click-to-paste in Slint text fields.
  A paste waits at most a second for the source.

### 2026-12-16 (Wayland without C, step one)
- **feat:** `stormdesk-platform`, a Slint platform on the Rust Wayland client with no C libraries
  (ADR-0009, #65). Windows are xdg-shell toplevels drawn by Slint's software renderer into wl_shm
  buffers. It handles pointer input, and keyboards read with kbvm, a Rust XKB implementation, with
  modifiers and repeat. It sets cursor shapes where the compositor offers them. Screen readers
  reach the windows over AT-SPI through accesskit. It is tested against the headless compositor.
  The apps keep Slint's winit backend until the platform covers everything they use from it.
- **spec:** PANEL-009, one panel per output (#67); COMP-015 and SET-006, one desktop across
  monitors, arranged by the user or an administrator default (#7, #43).

### 2026-12-16 (fonts without C)
- **feat:** Slint's font stack no longer uses the fontconfig C library: fontique 0.12.0 is vendored
  in `vendor/fontique` and patched in, with a Linux backend in Rust that reads the font
  configuration files (directories, includes, aliases, family match rules, selectfont globs),
  scans the fonts itself and picks fallback fonts by script coverage. `deny.toml` bans
  `yeslogic-fontconfig-sys`; #66 reviews the patch when upstream can do without it (#65).
- **chore:** `cargo xtask check-names` skips upstream files under `vendor/` and checks the files
  we add there (ADR-0008, #65).

### 2026-12-16 (window management)
- **feat:** the compositor has a pointer and keyboard on its seat, fed by the embedding program
  (`State::pointer_motion`, `pointer_button`, `key`; the headless harness through `state_mut`).
  A press on a window focuses and raises it; new windows open on top without focus; focus moves
  otherwise only for an xdg-activation token asked for with the serial of the user's latest
  input, or `State::activate` (#10, COMP-005).
- **feat:** move with Super+drag or a client's move request (its title bar), resize from the 8 px
  border, Super+right-drag or a client's resize request, keeping the edges not dragged in place;
  maximize into the usable area by a client's request or Super+Up, and restore the previous
  geometry by its unmaximize request, Super+Down or dragging it; minimize by a client's request,
  restored by `State::activate`. Maximized windows follow exclusive-zone changes (#11,
  COMP-006..008, COMP-010-a).
- **feat:** maximized windows refit when a layer surface's exclusive zone appears, changes or
  goes away (#13, COMP-010); `Headless::shell_pid` names the running shell, and the COMP-009-a
  headless test kills it with two windows open: a new shell links within 2 s and the windows
  keep their geometry (#12).
- **fix:** a new window is placed by its window geometry: a client whose geometry starts inside
  its surface (client-side shadows) was placed off by that offset (#11).

### 2026-12-16 (vertical panel)
- **feat:** `panel.edge` accepts `left` and `right` again: the panel lays out top to bottom, the
  layer surface is anchored to the full height with the panel's width as its exclusive zone, and
  a change applies live (#63, PANEL-006).

### 2026-12-16 (session, notifications, settings, shell socket)
- **BREAKING:** `stormdesk-session` and `data/stormdesk.desktop` are removed: the session could not
  start (the compositor has only a headless backend) and come back with #24 once it can (#54).
- **fix:** notifyd advertises only `body`, `body-markup` and `body-hyperlinks`, no longer actions,
  icons or persistence it does not have, and drops the never-emitted `ActionInvoked`; it expires
  notifications per `expire_timeout` and NOTIF-003 (5 s default, critical never) with
  `NotificationClosed` reason 1, and a replaced notification keeps its new timeout (#55).
- **feat:** settingsd emits `Changed(id, value)` after each stored `Set`; the shell reads its
  settings from settingsd and follows `Changed`: theme, panel height and edge (layer surface
  re-anchored and resized live), window list across workspaces (#56).
- **BREAKING:** the schema holds only keys a component applies: `appearance.reduce-motion`,
  `workspaces.count` and `notifications.do-not-disturb` are removed until their features exist, and
  `panel.edge` accepts only `bottom` and `top` until the panel has a vertical layout (#56).
- **fix:** settingsd moves a user settings file it rejects to `settings.toml.rejected-<seconds>`
  before anything can write over it, and stops if it cannot (#57).
- **feat:** the compositor serves the private shell socket (ADR-0006) with the `Hello`/`Welcome`
  handshake and a peer-credential check (only processes it launched, as its user), launches the
  shell with `--shell` and restarts it with the COMP-009 backoff; the shell connects to it (#58).

### 2026-12-16 (docs refresh)
- **docs:** README states what each crate does today, how it ships (it does not yet), the
  command lines, settings keys and defaults, and the D-Bus interfaces; CLAUDE.md, PLAN.md and
  ADR-0005 no longer describe a PR gate or CI that does not exist. Gaps filed: #54–#58.

### 2026-12-16 (desktop-entry locales)
- **fix:** localized desktop-entry keys follow the Desktop Entry Specification's matching order:
  the locale's encoding is dropped and `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`,
  `lang` are tried before the plain key, so `de_DE.UTF-8` finds `Name[de_DE]` (#52, finding
  5de40de5ecbf). `C`/`POSIX` use the plain key.

### 2026-12-16 (settingsd review findings)
- **fix:** an admin file's `locked` must be an array of known setting keys; anything else rejects
  the file, and an admin file that does not load stops settingsd instead of being skipped, so a
  broken lock never fails open (#50, finding 0c630255b8be, SET-005). A user file cannot lock keys.
- **fix:** `Set` changes the live store only after the user file is written: a temporary file in
  the same directory, synced, renamed over `settings.toml`, directory synced; a failed write
  leaves value and file unchanged (#51, finding 5fc251858667, SET-003).

### 2026-12-16
- **feat:** headless compositor and test harness (#5, COMP-001): `stormdesk-compositor` is a library
  plus binary; `State` holds the compositor, shm, output, seat, xdg-shell and wlr-layer-shell
  globals, places new toplevels by COMP-004 within the area layer exclusive zones leave, and arranges
  layer surfaces. `headless::Headless` runs it with one virtual output, over a listening socket or a
  socket pair, with `run_until` for tests. `stormdesk-compositor --backend headless` runs it.
- **feat:** the shell's panel as a wlr-layer-shell surface (#3, PANEL-001): own Slint platform with
  the software renderer, bottom edge, 40 px, exclusive zone, pointer input. The shell falls back to
  a regular window without layer-shell or with `--window`. Report: docs/spikes/0001.
- **feat:** in-compositor Slint fallback (#4): `slint_surface::FallbackPanel` renders the shell's
  panel source into a `MemoryRenderBuffer` and routes pointer input. Report: docs/spikes/0002.
- **feat:** xtask (#1): `ci` runs the stub sweep, name and colour checks, the Slint exception
  check, rustfmt, clippy, tests and cargo-deny, all `--locked`, and fails when cargo-deny is
  missing; `check-stubs`, `check-deny-slint` and `help` tasks; `run-nested` shows the panel in a
  window until the nested backend (#6). `scripts/build.sh` installs cargo-deny 0.22.3 and runs it.
- **feat:** cargo-deny policy (#2, ADR-0008): Slint GPL-3.0-only exceptions per crate, matched to
  the graph and checked to grant GPL only to Slint; Slint without `system-tray`; Linux targets;
  chrono advisory ignored with its reason; duplicates allowed.
- **fix:** the build compiles on the build VM: Smithay's DRM/udev/libinput/libseat/gbm features,
  which no code used and whose system libraries the VM lacks, wait for #6.
- **fix:** zero warnings: `warnings = "deny"` in every crate's lints; clippy findings in the model,
  notifyd and settingsd fixed; generated Slint code exempt from restriction lints; tree formatted.
- **chore:** compositor `--backend` offers only what exists (headless); the stub message is gone.
