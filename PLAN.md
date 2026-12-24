# stormdesk — Plan

A Rust-first, traditional-layout Linux desktop: a Wayland compositor, a shell (panel, menu, window list,
switcher, notifications, desklets), settings, and session services — all Rust, all MIT, written
clean-room from specs.

## 1. Goals

1. **Rust first.** Every first-party component is Rust. Other languages appear only at well-defined
   edges (Wasm extensions, third-party apps).
2. **Traditional desktop UX.** Bottom panel, application menu with search and categories, grouped
   window list, system tray, workspace switcher, Alt-Tab, edge/corner snapping, hot corners, desklets.
   Polished, calm and familiar; nothing a user has to relearn.
3. **Sovereign.** No dependency whose roadmap or license one vendor controls without a fallback.
   Reproducible builds, SBOM per release, cargo-deny-enforced licence allowlist.
4. **Clean room.** Specs come from public standards (Wayland protocols, freedesktop.org specs) and
   observed user-visible behaviour. No reading or porting source of existing desktops; no copied themes,
   icons or assets; no third-party trademarks in names, docs or UI.
5. **Runs on StormCOS** (Linux kernel today, StormKernel later) and any mainstream Linux distro.

## 2. Non-goals (v1)

- X11 session (XWayland for legacy apps only).
- Compatibility with any existing desktop's JavaScript/applet API.
- Our own web browser (separate repo, see §8).
- Mobile/touch-first layouts.

## 3. Architecture

```mermaid
flowchart TB
    subgraph session["User session · Wayland clients"]
        direction LR
        shell["<b>stormdesk-shell</b><br/>panel · menu · window list<br/>switcher · notifications · extensions"]
        settings["<b>stormdesk-settings</b><br/>settings app"]
        apps["<b>Third-party apps</b><br/>GTK · Qt · web"]
    end

    comp["<b>stormdesk-compositor</b> · Smithay<br/>window policy · snapping · workspaces · hot corners<br/>KMS/DRM · input devices · XWayland"]

    subgraph services["Session services · D-Bus"]
        direction LR
        sess["<b>stormdesk-session</b><br/>start · logout"]
        settingsd["<b>stormdesk-settingsd</b><br/>settings store"]
        notifyd["<b>stormdesk-notifyd</b><br/>notifications"]
    end

    kernel["<b>Linux kernel or StormKernel</b><br/>DRM · input · logind"]

    shell -- "layer-shell · stormdesk-proto" --> comp
    settings -- "xdg-shell" --> comp
    apps -- "xdg-shell · XWayland" --> comp
    comp --> kernel
    shell -. "Notifications" .-> notifyd
    settings -. "Settings1" .-> settingsd

    classDef ours fill:#EEEDFE,stroke:#534AB7,color:#26215C
    classDef svc fill:#E1F5EE,stroke:#0F6E56,color:#04342C
    classDef ext fill:#EFEFEF,stroke:#5E5E5E,color:#2C2C2C
    class shell,settings,comp ours
    class sess,settingsd,notifyd svc
    class apps,kernel ext
```

Purple: stormdesk UI and compositor. Teal: stormdesk background services. Grey: outside the project.
Shared crates not drawn: `stormdesk-model` (toolkit-agnostic logic), `stormdesk-theme` (design
tokens), `stormdesk-proto` (private IPC and settings schema), `stormdesk-ext-host` (Wasm extensions,
hosted inside the shell).

Key boundaries:
- **Compositor owns policy for windows** (placement, focus, snapping, workspaces, animations).
- **Shell is a privileged Wayland client**: layer-shell surfaces for panel/menus/OSD, foreign-toplevel
  for the window list, a private `stormdesk-proto` channel for things no standard protocol covers.
- **`stormdesk-model` is toolkit-agnostic.** All shell logic (window grouping, menu index, search,
  workspace state) lives there with unit tests. The Slint layer is thin. This keeps the toolkit
  replaceable (ADR-0002).
- **Theme is data.** `stormdesk-theme` holds design tokens (colour, spacing, radii, type scale,
  motion) consumed by Slint styles and exported as a GTK/Qt colour scheme so third-party apps match.

## 4. Repository layout decision

**Two repos.** One monorepo now, one later. See ADR-0001.

| Repo | Contents | Why separate |
|---|---|---|
| `stormdesk` (this) | compositor, shell, model, proto, theme, settings, daemons, ext-host, specs | Components version and release together; the private IPC changes in lockstep; one CI, one agent fleet tree |
| `stormbrowse` (Phase 5) | Servo engine + Slint browser UI | Huge dependency tree, different release cadence (tracks Servo monthly), useful outside the desktop |

Specs live **in** `stormdesk/specs/` so every issue links to a spec in the same tree.

## 5. Phases and milestones

Each milestone has an exit test. Nothing advances on "looks done".

**Timing basis.** Sized for the agent fleet, not a human team. The from-scratch Rust kernel took
about 5 weeks; the desktop is smaller than the kernel, so the target is **~5 weeks to 1.0**, with the
browser running as a separate track. The limits are spec quality and subscription capacity, not
typing speed. Phases overlap: specs for phase N+1 are written while phase N is being implemented, and
epics inside a phase run in parallel (compositor, shell, daemons, theme on separate agent trees).

| Phase | Calendar | Parallel tracks |
|---|---|---|
| 0 Foundations | days 1–3 | specs for M1+M2, spikes, CI |
| 1 It is a desktop | week 1 | compositor · panel/window list · session |
| 2 It feels right | week 2 | menu · switcher/workspaces/snapping · notifications · theme |
| 3 Settings and system | week 3 | settingsd + app · lock/idle/power · portals |
| 4 Extensibility | week 4 | WIT + host · three first-party extensions |
| 5 Release | week 5 | packaging, SBOM, accessibility, i18n, daily-use soak |
| Browser (`stormbrowse`) | weeks 3–8, separate repo | Servo embedding + Slint UI; default when compat suite passes |

### Phase 0 — Foundations (days 1–3)
- Workspace, CI, cargo-deny, toolchain pin, nested-run tooling (`cargo xtask run-nested`).
- Specs written for Phase 1 components (§specs/).
- ADRs 0001–0007 accepted.
- **Exit:** `cargo xtask ci` green; specs for M1 reviewed.

### Phase 1 — It is a desktop (M1, week 1)
- Compositor: nested (ADR-0010) and DRM/KMS (ADR-0011) backends, xdg-shell, layer-shell, keyboard/pointer from
  the kernel's event devices (ADR-0012), focus, move/resize, maximize, minimize, XWayland.
- Shell: panel with launcher button, grouped window list, clock, tray (StatusNotifierItem).
- Session: start compositor + shell + daemons, clean logout.
- **Exit:** log in on bare metal, launch apps, switch between them from the panel, log out. Survives a
  shell crash (compositor restarts the shell; windows remain).

### Phase 2 — It feels right (M2, week 2)
- Application menu: categories, favourites, search (fuzzy, by name/keywords/generic name), recent.
- Alt-Tab switcher with live thumbnails (screencopy).
- Workspaces + switcher; edge/corner snapping with preview; hot corners.
- Notifications daemon + popups + history; OSD for volume/brightness.
- Theme v1: original light and dark themes, accent colours, original icon set seeded.
- **Exit:** a scripted 30-minute daily-use run (spec `specs/acceptance/daily-use.md`) with no defect.

### Phase 3 — Settings and system (M3, week 3)
- `stormdesk-settings`: display (scaling, multi-monitor, refresh), input, keyboard shortcuts,
  appearance, panel, power, sound, network (NetworkManager D-Bus), users, default apps.
- `stormdesk-settingsd`: typed settings store, schema, change signals.
- Screen lock (ext-session-lock), idle (ext-idle-notify), power profiles.
- **Exit:** a user can configure everything in the daily-use spec without a terminal.

### Phase 4 — Extensibility (M4, week 4)
- Wasm component-model extension host (wasmtime) with the WIT API in `wit/`.
- Extension types: panel applets, desklets, menu search providers.
- Capability model: each extension declares capabilities; user grants them.
- **Exit:** three first-party extensions shipped as Wasm (weather desklet, system monitor applet,
  calculator search provider) with no host-side special-casing.

### Phase 5 — Browser and release (M5, week 5)
- Create `stormbrowse` repo: Servo + Slint browser UI using `stormdesk-theme`.
- Servo-backed web view for internal HTML surfaces (help, web desklets).
- Packaging: StormCOS image, RPM/DEB, reproducible build, SBOM, signed releases.
- Accessibility pass (AT-SPI via Slint's accessibility support), i18n.
- **Exit:** public 1.0 of stormdesk; stormbrowse preview.

## 6. Risks

| Risk | Mitigation |
|---|---|
| Slint licence: GPLv3 / royalty-free (apps only, embedded excluded, attribution) / commercial. A desktop shell shipped as part of an OS may not count as an "application"; appliance/kiosk use may count as embedded. | Decided 2026-12-23 (ADR-0002): the royalty-free licence, so stormdesk stays MIT, with its attribution in the About views. Appliance and kiosk builds with a Slint UI are outside it until SixtyFPS says otherwise. Toolkit-agnostic `stormdesk-model` keeps a swap to an MIT toolkit (iced) to the view layer only. |
| Layer-shell / custom surface support in Slint | Spiked in Phase 0: the panel runs as a layer-shell client on our own Slint platform (docs/spikes/0001); the in-compositor fallback renders the same `.slint` source (docs/spikes/0002). |
| Smithay API churn | Pin versions; upgrade on a schedule, not per release. |
| Servo compatibility | Ship a mainstream browser as default until stormbrowse passes the compatibility bar. |
| Scope creep from "match everything" | Specs are the scope. A behaviour not in a spec is not built. |
| Trademark/clean-room contamination | Reviewer checklist applied to commits (no PR gate); `cargo xtask check-names` runs in `cargo xtask ci`. |

## 7. Agent fleet operation

- One GitHub issue per component task; every issue links a spec section and has acceptance tests.
- Roles: implement, review, doc. Review checks clean-room rules and spec conformance.
- `backlog/epics.yaml` → `scripts/create-issues.sh` seeds the tracker.
- CLAUDE.md is the contract for agents working in this repo.

## 8. Browser

Default to a mainstream browser at first. Servo is used inside the desktop for known HTML content.
`stormbrowse` is built in Phase 5 and becomes the default once it passes the compatibility suite
defined in its own repo.
