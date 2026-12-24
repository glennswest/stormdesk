//! DRM/KMS backend (COMP-001, COMP-021, ADR-0011): the compositor on real displays and input
//! devices, without another session under it.
//!
//! - The seat comes from libseat: devices are opened through it, and it says when the user
//!   switches to another virtual terminal and back.
//! - Each display device ([`Card`]) found by udev has its own GBM buffers and OpenGL ES renderer,
//!   and drives its own connectors. Each connected monitor is an output ([`Head`]), added and
//!   removed as it is plugged in and out, in the mode the display arrangement gives it.
//! - An output is drawn when something changed, at most once per refresh of its monitor, and its
//!   clients get their frame callbacks when the monitor showed the frame.
//! - libinput's pointers, keyboards and touch screens are the compositor's input.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmNode};
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event as _, InputEvent, KeyState,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, TouchEvent,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{UdevBackend, UdevEvent};
use smithay::output::Mode as OutputMode;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::drm::control::{
    Device as _, Mode as KmsMode, ModeFlags, ModeTypeFlags, ResourceHandles, connector, crtc,
};
use smithay::reexports::input::{self, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::utils::DeviceFd;
use tracing::{debug, info, warn};

use crate::arrangement::{Monitor, MonitorMode};
use crate::backend::gpu;
use crate::edid::{self, Identity};
use crate::headless::{Headless, HeadlessError};
use crate::policy::Rect;
use crate::render::Artwork;
use crate::state::{OutputInfo, State};

/// What an output shows where nothing is drawn: the screenshots' colour.
const EMPTY: [f32; 4] = [0.125, 0.125, 0.125, 1.0];

/// The buffer formats an output may use, best first.
const FORMATS: [Fourcc; 3] = [Fourcc::Argb8888, Fourcc::Xrgb8888, Fourcc::Abgr8888];

/// Errors starting or running the DRM/KMS backend.
#[derive(Debug, thiserror::Error)]
pub enum DrmBackendError {
    #[error("the seat: {0} (is seatd or logind running, and this a virtual terminal?)")]
    Seat(String),
    #[error("finding display devices: {0}")]
    Udev(std::io::Error),
    #[error("input devices of seat {0} cannot be used")]
    Input(String),
    #[error("no display device can be used; the log says why for each")]
    NoDisplay,
    #[error(transparent)]
    Compositor(#[from] HeadlessError),
}

/// Why a display device or a monitor is not used.
#[derive(Debug, thiserror::Error)]
#[error("{what}: {why}")]
struct CardError {
    what: &'static str,
    why: String,
}

/// Turn an error into a [`CardError`] saying what failed.
fn failed<E: std::fmt::Display>(what: &'static str) -> impl FnOnce(E) -> CardError {
    move |e| CardError {
        what,
        why: e.to_string(),
    }
}

/// What the devices told the event loop, handled after each dispatch.
enum Event {
    Input(InputEvent<LibinputInputBackend>),
    Session(SessionEvent),
    Device(UdevEvent),
    /// A monitor on this device's CRTC showed the frame queued for it.
    Shown(u64, crtc::Handle),
}

type Events = Rc<RefCell<Vec<Event>>>;

type KmsCompositor =
    DrmCompositor<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

/// A connected monitor and what drives it.
struct Head {
    connector: connector::Handle,
    crtc: crtc::Handle,
    monitor: Monitor,
    /// The kernel's modes, in the order of the monitor's.
    modes: Vec<KmsMode>,
    kms: KmsCompositor,
    /// The mode it is in.
    mode: MonitorMode,
    /// A mode the device refused, not tried again until another is asked for.
    refused: Option<MonitorMode>,
    /// Something changed since it was last drawn.
    stale: bool,
    /// A frame is on its way to the monitor: the next waits until it is shown.
    in_flight: bool,
    /// Not drawn again before this.
    next: Instant,
    /// Drawing failed last time, so the next failure is not news.
    failing: bool,
}

impl Head {
    /// How long the monitor shows a frame.
    fn frame(&self) -> Duration {
        frame_time(self.mode.refresh)
    }
}

/// A display device.
struct Card {
    id: u64,
    /// Dropped before the renderer and device they use.
    heads: Vec<Head>,
    renderer: GlesRenderer,
    gbm: GbmDevice<DrmDeviceFd>,
    drm: DrmDevice,
    source: RegistrationToken,
    /// The device clients' buffers can be shown from without drawing.
    node: Option<DrmNode>,
    /// Clients' GPU buffers are imported here.
    imports: bool,
}

/// The compositor on the DRM/KMS backend.
pub struct Drm {
    /// Dropped before the seat (in `comp`'s event loop), which closes their devices.
    cards: Vec<Card>,
    /// The display devices there are, used or not.
    paths: BTreeMap<u64, PathBuf>,
    comp: Headless,
    session: LibSeatSession,
    libinput: Libinput,
    keyboards: Vec<input::Device>,
    events: Events,
    art: Artwork,
    active: bool,
    /// A display device was in use at some time.
    started: bool,
    start: Instant,
}

impl std::fmt::Debug for Drm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drm")
            .field("comp", &self.comp)
            .field("devices", &self.paths)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl Drm {
    /// Take the seat this process is on and show `comp` (made with
    /// [`Headless::without_outputs`]) on its monitors. Where the seat is not active yet (another
    /// virtual terminal is shown), the monitors are used once it is.
    pub fn new(mut comp: Headless) -> Result<Self, DrmBackendError> {
        let events = Events::default();
        let (session, notifier) =
            LibSeatSession::new().map_err(|e| DrmBackendError::Seat(e.to_string()))?;
        let queue = Rc::clone(&events);
        comp.insert_source(notifier, move |e, _, _| {
            queue.borrow_mut().push(Event::Session(e));
        })?;
        let seat = session.seat();

        let udev = UdevBackend::new(&seat).map_err(DrmBackendError::Udev)?;
        let paths = udev
            .device_list()
            .map(|(id, path)| (id, path.to_path_buf()))
            .collect();
        let queue = Rc::clone(&events);
        comp.insert_source(udev, move |e, _, _| {
            queue.borrow_mut().push(Event::Device(e));
        })?;

        let mut libinput = Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
        libinput
            .udev_assign_seat(&seat)
            .map_err(|()| DrmBackendError::Input(seat.clone()))?;
        let queue = Rc::clone(&events);
        comp.insert_source(
            LibinputInputBackend::new(libinput.clone()),
            move |e, _, _| {
                queue.borrow_mut().push(Event::Input(e));
            },
        )?;

        let active = session.is_active();
        if !active {
            // Its devices cannot be opened yet: they are when the seat becomes active.
            libinput.suspend();
        }
        info!(seat, active, ?paths, "on the seat");
        let mut drm = Self {
            cards: Vec::new(),
            paths,
            comp,
            session,
            libinput,
            keyboards: Vec::new(),
            events,
            art: Artwork::new(),
            active,
            started: false,
            start: Instant::now(),
        };
        if active {
            drm.open_cards()?;
        }
        Ok(drm)
    }

    /// The compositor.
    pub fn compositor(&self) -> &Headless {
        &self.comp
    }

    /// The compositor, to change.
    pub fn compositor_mut(&mut self) -> &mut Headless {
        &mut self.comp
    }

    /// Run until the user has logged out (SESS-004) or the process is killed.
    pub fn run(&mut self) -> Result<(), DrmBackendError> {
        while !self.comp.state_mut().logged_out() {
            self.dispatch(Duration::from_secs(1))?;
        }
        Ok(())
    }

    /// Handle what clients and devices sent, waiting up to `timeout`, and draw the outputs that
    /// are due.
    pub fn dispatch(&mut self, timeout: Duration) -> Result<(), DrmBackendError> {
        self.comp.dispatch(self.wait(timeout))?;
        let events = std::mem::take(&mut *self.events.borrow_mut());
        let mut changed = self.comp.take_changed();
        for event in events {
            match event {
                Event::Shown(card, crtc) => self.shown(card, crtc),
                Event::Input(e) => {
                    self.input(e);
                    changed = true;
                }
                Event::Session(e) => {
                    self.session_event(e)?;
                    changed = true;
                }
                Event::Device(e) => {
                    self.device_event(e);
                    changed = true;
                }
            }
        }
        self.import_buffers();
        if let Some(vt) = self.comp.state_mut().take_vt_request()
            && let Err(e) = self.session.change_vt(vt)
        {
            warn!(vt, %e, "switching virtual terminal");
        }
        if let Some(leds) = self.comp.state_mut().take_leds() {
            for k in &mut self.keyboards {
                k.led_update(leds.into());
            }
        }
        if changed {
            self.follow_modes();
            self.art.forget_closed(self.comp.state());
            for head in self.cards.iter_mut().flat_map(|c| &mut c.heads) {
                head.stale = true;
            }
        }
        self.draw_due();
        self.comp.flush()?;
        Ok(())
    }

    /// How long the event loop may sleep: until the next output is due, or `limit`.
    fn wait(&self, limit: Duration) -> Duration {
        if !self.active {
            return limit;
        }
        let now = Instant::now();
        self.cards
            .iter()
            .flat_map(|c| &c.heads)
            .filter(|h| h.stale && !h.in_flight)
            .map(|h| h.next.saturating_duration_since(now))
            .fold(limit, Duration::min)
    }

    fn session_event(&mut self, event: SessionEvent) -> Result<(), DrmBackendError> {
        match event {
            SessionEvent::PauseSession => {
                info!("the seat went to another session");
                self.active = false;
                self.libinput.suspend();
                self.comp.state_mut().touch_cancel();
                for card in &mut self.cards {
                    card.drm.pause();
                }
            }
            SessionEvent::ActivateSession => {
                info!("the seat is ours");
                self.active = true;
                if self.libinput.resume().is_err() {
                    warn!("input devices did not all come back");
                }
                let now = Instant::now();
                for card in &mut self.cards {
                    if let Err(e) = card.drm.activate(false) {
                        warn!(%e, "taking a display device back");
                    }
                    for head in &mut card.heads {
                        // A frame queued before the switch may never have been shown.
                        let _ = head.kms.frame_submitted();
                        if let Err(e) = head.kms.reset_state() {
                            warn!(output = head.monitor.connector, %e, "taking an output back");
                        }
                        // The other terminal drew over the picture: all of it is new, not only
                        // what changes from here on.
                        head.kms.reset_buffer_ages();
                        head.in_flight = false;
                        head.next = now;
                    }
                }
                // Monitors may have been plugged in and out meanwhile.
                for i in 0..self.cards.len() {
                    self.scan(i);
                }
                self.open_cards()?;
            }
        }
        Ok(())
    }

    fn device_event(&mut self, event: UdevEvent) {
        match event {
            UdevEvent::Added { device_id, path } => {
                self.paths.insert(device_id, path.clone());
                if self.active {
                    self.open_card(device_id, &path);
                }
            }
            UdevEvent::Changed { device_id } => {
                if self.active
                    && let Some(i) = self.cards.iter().position(|c| c.id == device_id)
                {
                    self.scan(i);
                }
            }
            UdevEvent::Removed { device_id } => {
                self.paths.remove(&device_id);
                if let Some(i) = self.cards.iter().position(|c| c.id == device_id) {
                    let card = self.cards.remove(i);
                    for head in &card.heads {
                        self.comp.state_mut().remove_output(&head.monitor.connector);
                    }
                    self.close_card(card);
                }
            }
        }
    }

    /// Use every display device not in use yet. An error where none ever could be.
    fn open_cards(&mut self) -> Result<(), DrmBackendError> {
        for (id, path) in self.paths.clone() {
            self.open_card(id, &path);
        }
        if !self.cards.is_empty() {
            self.started = true;
        } else if self.started {
            // The session outlives its displays: they may be plugged in again.
            warn!("no display device left");
        } else {
            return Err(DrmBackendError::NoDisplay);
        }
        Ok(())
    }

    fn open_card(&mut self, id: u64, path: &Path) {
        if self.cards.iter().any(|c| c.id == id) {
            return;
        }
        match self.try_open_card(id, path) {
            Ok(card) => {
                self.cards.push(card);
                self.scan(self.cards.len() - 1);
            }
            Err(e) => warn!(path = %path.display(), %e, "display device not used"),
        }
    }

    fn try_open_card(&mut self, id: u64, path: &Path) -> Result<Card, CardError> {
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
        let fd = self.session.open(path, flags).map_err(failed("opening"))?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let (drm, notifier) = DrmDevice::new(fd.clone(), true).map_err(failed("mode setting"))?;
        let gbm = GbmDevice::new(fd).map_err(failed("buffers"))?;
        let gpu = gpu::open(gbm.clone()).map_err(failed("rendering"))?;
        let queue = Rc::clone(&self.events);
        let source = self
            .comp
            .insert_source(notifier, move |e, _, _| match e {
                DrmEvent::VBlank(crtc) => queue.borrow_mut().push(Event::Shown(id, crtc)),
                DrmEvent::Error(e) => warn!(%e, "display device"),
            })
            .map_err(failed("events"))?;
        info!(path = %path.display(), software = gpu.software, atomic = drm.is_atomic(), "display device");
        // Clients draw with the first device that has a GPU.
        let imports = !gpu.software && !self.cards.iter().any(|c| c.imports);
        if imports {
            let formats = gpu.renderer.dmabuf_formats().iter().copied().collect();
            let device = gpu.node.map(|n| n.dev_id());
            self.comp.state_mut().offer_dmabuf(device, formats);
        }
        Ok(Card {
            id,
            heads: Vec::new(),
            renderer: gpu.renderer,
            gbm,
            drm,
            source,
            node: gpu.node,
            imports,
        })
    }

    /// Let go of a device that is gone.
    fn close_card(&mut self, card: Card) {
        info!(id = card.id, "display device removed");
        self.comp.remove_source(card.source);
        let fd = card.drm.device_fd().device_fd();
        drop(card);
        // The seat closes the device, once nothing else holds it.
        if let Ok(fd) = TryInto::<std::os::fd::OwnedFd>::try_into(fd)
            && let Err(e) = self.session.close(fd)
        {
            debug!(%e, "closing a display device");
        }
    }

    /// Bring card `i`'s outputs in line with the monitors connected to it.
    fn scan(&mut self, i: usize) {
        let card = &mut self.cards[i];
        let state = self.comp.state_mut();
        let resources = match card.drm.resource_handles() {
            Ok(r) => r,
            Err(e) => {
                warn!(%e, "reading a display device's connectors");
                return;
            }
        };
        let found: Vec<Connected> = resources
            .connectors()
            .iter()
            .filter_map(|c| connected(&card.drm, &resources, *c))
            .collect();
        // Gone, or another monitor on the same connector.
        card.heads.retain(|h| {
            let stays = found
                .iter()
                .any(|f| f.connector == h.connector && f.monitor == h.monitor);
            if !stays {
                info!(output = h.monitor.connector, "monitor disconnected");
                state.remove_output(&h.monitor.connector);
            }
            stays
        });
        let new: Vec<Connected> = found
            .into_iter()
            .filter(|f| !card.heads.iter().any(|h| h.connector == f.connector))
            .collect();
        let free: Vec<Vec<crtc::Handle>> = new
            .iter()
            .map(|f| {
                f.crtcs
                    .iter()
                    .copied()
                    .filter(|c| !card.heads.iter().any(|h| h.crtc == *c))
                    .collect()
            })
            .collect();
        for (f, crtc) in new.into_iter().zip(assign(&free)) {
            let name = f.monitor.connector.clone();
            let Some(crtc) = crtc else {
                warn!(output = name, "more monitors than the device can drive");
                continue;
            };
            info!(
                output = name,
                identity = f.monitor.identity(),
                "monitor connected"
            );
            state.add_output(f.monitor.clone());
            match card.head(state, f, crtc) {
                Ok(head) => card.heads.push(head),
                Err(e) => {
                    warn!(output = name, %e, "monitor not used");
                    state.remove_output(&name);
                }
            }
        }
    }

    /// Put each monitor in the mode its output has: the arrangement or a client changed it.
    fn follow_modes(&mut self) {
        if !self.active {
            return;
        }
        let outputs = self.comp.state().outputs();
        for head in self.cards.iter_mut().flat_map(|c| &mut c.heads) {
            let Some(want) = outputs
                .iter()
                .find(|o| o.name == head.monitor.connector)
                .map(wanted)
            else {
                continue;
            };
            if want == head.mode || head.refused == Some(want) {
                continue;
            }
            let output = head.monitor.connector.as_str();
            let kms = head
                .monitor
                .modes
                .iter()
                .position(|m| *m == want)
                .and_then(|i| head.modes.get(i));
            let result = match kms {
                Some(m) => head.kms.use_mode(*m).map_err(failed("setting the mode")),
                None => Err(CardError {
                    what: "setting the mode",
                    why: "the monitor does not have it".into(),
                }),
            };
            match result {
                Ok(()) => {
                    info!(output, ?want, "mode set");
                    head.mode = want;
                    head.refused = None;
                }
                Err(e) => {
                    warn!(output, ?want, %e, "keeping the mode it has");
                    head.refused = Some(want);
                    self.comp
                        .state_mut()
                        .set_output_mode(output, head.mode.size());
                }
            }
        }
    }

    /// A monitor showed the frame queued for it.
    fn shown(&mut self, card: u64, crtc: crtc::Handle) {
        let time = self.start.elapsed();
        let Some(head) = self
            .cards
            .iter_mut()
            .filter(|c| c.id == card)
            .flat_map(|c| &mut c.heads)
            .find(|h| h.crtc == crtc)
        else {
            return;
        };
        if let Err(e) = head.kms.frame_submitted() {
            warn!(output = head.monitor.connector, %e, "after a frame");
        }
        head.in_flight = false;
        // Straight away, except on virtual displays that call every frame shown at once: there a
        // client that keeps drawing would take the whole CPU.
        head.next = Instant::now().max(head.next - head.frame() / 2);
        self.comp.state().send_frames(&head.monitor.connector, time);
    }

    /// Draw the outputs that changed and are due.
    fn draw_due(&mut self) {
        if !self.active {
            return;
        }
        let now = Instant::now();
        let state = self.comp.state();
        for card in &mut self.cards {
            for head in &mut card.heads {
                if !head.stale || head.in_flight || now < head.next {
                    continue;
                }
                let name = &head.monitor.connector;
                let Some(output) = state.output_named(name) else {
                    continue;
                };
                head.next = now + head.frame();
                let elements = self.art.elements(&mut card.renderer, state, &output);
                match draw(&mut head.kms, &mut card.renderer, &elements) {
                    Ok(queued) => {
                        head.stale = false;
                        head.failing = false;
                        head.in_flight = queued;
                        if !queued {
                            // Nothing to show, so no monitor will say it was shown: clients that
                            // wait for the next frame hear now.
                            state.send_frames(name, self.start.elapsed());
                        }
                    }
                    // Tried again at the next refresh.
                    Err(e) if head.failing => debug!(output = name, %e, "drawing"),
                    Err(e) => {
                        head.failing = true;
                        warn!(output = name, %e, "drawing");
                    }
                }
            }
        }
    }

    /// Answer the clients that handed over GPU buffers.
    fn import_buffers(&mut self) {
        let imports = self.comp.state_mut().take_dmabuf_imports();
        if imports.is_empty() {
            return;
        }
        let mut card = self.cards.iter_mut().find(|c| c.imports);
        for (dmabuf, notifier) in imports {
            let taken =
                card.as_mut()
                    .is_some_and(|c| match c.renderer.import_dmabuf(&dmabuf, None) {
                        Ok(_) => {
                            dmabuf.set_node(c.node);
                            true
                        }
                        Err(e) => {
                            debug!(%e, "a client's buffer cannot be used");
                            false
                        }
                    });
            if taken {
                // An error means the client is gone.
                let _ = notifier.successful::<State>();
            } else {
                notifier.failed();
            }
        }
    }

    fn input(&mut self, event: InputEvent<LibinputInputBackend>) {
        let state = self.comp.state_mut();
        match event {
            InputEvent::DeviceAdded { device } => {
                debug!(name = device.name(), "input device added");
                if device.has_capability(input::DeviceCapability::Keyboard) {
                    let mut device = device;
                    device.led_update(state.leds().into());
                    self.keyboards.push(device);
                }
            }
            InputEvent::DeviceRemoved { device } => {
                debug!(name = device.name(), "input device removed");
                self.keyboards.retain(|k| *k != device);
            }
            InputEvent::Keyboard { event } => {
                // The compositor's codes are Linux's, 8 below the keyboard map's.
                let code = event.key_code().raw().saturating_sub(8);
                state.key(code, event.state() == KeyState::Pressed, event.time_msec());
            }
            InputEvent::PointerMotion { event } => {
                let (x, y) = state.pointer_position();
                let to = (x + event.delta_x(), y + event.delta_y());
                state.pointer_motion(to, event.time_msec());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let device = event.device();
                if let Some(area) = device_area(&state.outputs(), device.output_name(), true) {
                    state.pointer_motion(place(&event, area), event.time_msec());
                }
            }
            InputEvent::PointerButton { event } => state.pointer_button(
                event.button_code(),
                event.state() == ButtonState::Pressed,
                event.time_msec(),
            ),
            InputEvent::PointerAxis { event } => {
                let amount = |axis: Axis| {
                    let v120 = event.amount_v120(axis).map(|v| v.round() as i32);
                    event.amount(axis).map(|v| (v, v120))
                };
                let source: AxisSource = event.source();
                state.pointer_scroll(
                    source,
                    amount(Axis::Horizontal),
                    amount(Axis::Vertical),
                    event.time_msec(),
                );
            }
            InputEvent::TouchDown { event } => {
                let device = event.device();
                if let Some(area) = device_area(&state.outputs(), device.output_name(), false) {
                    let p = place(&event, area);
                    state.touch_down(slot(event.slot()), p, event.time_msec());
                }
            }
            InputEvent::TouchMotion { event } => {
                let device = event.device();
                if let Some(area) = device_area(&state.outputs(), device.output_name(), false) {
                    let p = place(&event, area);
                    state.touch_motion(slot(event.slot()), p, event.time_msec());
                }
            }
            InputEvent::TouchUp { event } => {
                state.touch_up(slot(event.slot()), event.time_msec());
            }
            InputEvent::TouchCancel { .. } => state.touch_cancel(),
            // Each touch event is a frame of its own; gestures, tablets and switches are not
            // used yet.
            _ => {}
        }
    }
}

impl Card {
    /// Start driving a monitor whose output `state` already has.
    fn head(
        &mut self,
        state: &State,
        found: Connected,
        crtc: crtc::Handle,
    ) -> Result<Head, CardError> {
        let name = &found.monitor.connector;
        let output = state.output_named(name).ok_or_else(|| CardError {
            what: "arranging it",
            why: "it has no output".into(),
        })?;
        let mode = state
            .outputs()
            .iter()
            .find(|o| o.name == *name)
            .map(wanted)
            .filter(|m| found.monitor.modes.contains(m))
            .unwrap_or(found.monitor.modes[0]);
        let kms_mode = found
            .monitor
            .modes
            .iter()
            .position(|m| *m == mode)
            .and_then(|i| found.modes.get(i))
            .copied()
            .ok_or_else(|| CardError {
                what: "choosing a mode",
                why: "it has none".into(),
            })?;
        let surface = self
            .drm
            .create_surface(crtc, kms_mode, &[found.connector])
            .map_err(failed("setting the mode"))?;
        let formats: Vec<_> = self
            .renderer
            .egl_context()
            .dmabuf_render_formats()
            .iter()
            .copied()
            .collect();
        let kms = DrmCompositor::new(
            &output,
            surface,
            None,
            GbmAllocator::new(
                self.gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            ),
            GbmFramebufferExporter::new(self.gbm.clone(), self.node),
            FORMATS,
            formats,
            self.drm.cursor_size(),
            Some(self.gbm.clone()),
        )
        .map_err(failed("its buffers"))?;
        info!(output = name, ?mode, "monitor driven");
        Ok(Head {
            connector: found.connector,
            crtc,
            monitor: found.monitor,
            modes: found.modes,
            kms,
            mode,
            refused: None,
            stale: true,
            in_flight: false,
            next: Instant::now(),
            failing: false,
        })
    }
}

/// Draw `elements` (front to back) and queue the frame. Whether there was anything new to show.
fn draw(
    kms: &mut KmsCompositor,
    renderer: &mut GlesRenderer,
    elements: &[crate::render::OutputElement],
) -> Result<bool, CardError> {
    // A client's fullscreen buffer and the cursor may go to the display as they are. Overlay
    // planes are left alone: drivers differ too much in what they accept together.
    let flags = FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT;
    let empty = {
        let frame = kms
            .render_frame(renderer, elements, EMPTY, flags)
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
    kms.queue_frame(()).map_err(failed("showing the frame"))?;
    Ok(true)
}

/// A connected monitor, as its connector describes it.
struct Connected {
    connector: connector::Handle,
    monitor: Monitor,
    /// The kernel's modes, in the order of the monitor's.
    modes: Vec<KmsMode>,
    /// The CRTCs that can drive it.
    crtcs: Vec<crtc::Handle>,
}

/// The monitor on `handle`; `None` where there is none for a desktop.
fn connected(
    drm: &DrmDevice,
    resources: &ResourceHandles,
    handle: connector::Handle,
) -> Option<Connected> {
    let info = drm
        .get_connector(handle, true)
        .map_err(|e| warn!(%e, "reading a connector"))
        .ok()?;
    if info.state() != connector::State::Connected {
        return None;
    }
    let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
    if property(drm, handle, "non-desktop").is_some_and(|v| v != 0) {
        info!(
            output = name,
            "not a desktop monitor (a headset?), left alone"
        );
        return None;
    }
    let mut modes: Vec<(MonitorMode, KmsMode)> = Vec::new();
    let mut listed: Vec<KmsMode> = info
        .modes()
        .iter()
        .filter(|m| !m.flags().contains(ModeFlags::INTERLACE))
        .copied()
        .collect();
    // The preferred mode first; the kernel lists the others best first.
    listed.sort_by_key(|m| !m.mode_type().contains(ModeTypeFlags::PREFERRED));
    for m in listed {
        let mode = monitor_mode(m);
        if mode.width > 0 && mode.height > 0 && !modes.iter().any(|(k, _)| *k == mode) {
            modes.push((mode, m));
        }
    }
    if modes.is_empty() {
        warn!(output = name, "monitor without a usable mode");
        return None;
    }
    let mut crtcs = Vec::new();
    for e in info.encoders() {
        if let Ok(e) = drm.get_encoder(*e) {
            for c in resources.filter_crtcs(e.possible_crtcs()) {
                if !crtcs.contains(&c) {
                    crtcs.push(c);
                }
            }
        }
    }
    let identity = property(drm, handle, "EDID")
        .filter(|blob| *blob != 0)
        .and_then(|blob| drm.get_property_blob(blob).ok())
        .and_then(|data| edid::identity(&data))
        .unwrap_or_else(|| Identity {
            // Nothing says what it is: the connector stands in.
            make: "Unknown".into(),
            model: name.clone(),
            serial: String::new(),
        });
    let (monitor_modes, modes) = modes.into_iter().unzip();
    Some(Connected {
        connector: handle,
        monitor: Monitor {
            connector: name,
            make: identity.make,
            model: identity.model,
            serial: identity.serial,
            modes: monitor_modes,
            scale: 1.0,
        },
        modes,
        crtcs,
    })
}

/// The value of a connector's property.
fn property(drm: &DrmDevice, connector: connector::Handle, name: &str) -> Option<u64> {
    let set = drm.get_properties(connector).ok()?;
    set.iter().find_map(|(id, value)| {
        let info = drm.get_property(*id).ok()?;
        (info.name().to_str() == Ok(name)).then_some(*value)
    })
}

fn monitor_mode(mode: KmsMode) -> MonitorMode {
    let m = OutputMode::from(mode);
    MonitorMode {
        width: m.size.w,
        height: m.size.h,
        refresh: m.refresh,
    }
}

/// The mode an output has in the desktop.
fn wanted(o: &OutputInfo) -> MonitorMode {
    MonitorMode {
        width: o.mode.0,
        height: o.mode.1,
        refresh: o.refresh,
    }
}

/// How long a frame is shown at `refresh` millihertz; 60 Hz where that is not known.
fn frame_time(refresh: i32) -> Duration {
    let mhz = u64::try_from(refresh)
        .ok()
        .filter(|r| *r > 0)
        .unwrap_or(60_000);
    Duration::from_nanos(1_000_000_000_000 / mhz)
}

/// One of `free` for each monitor, no two the same, for as many monitors as can have one: each
/// inner list is what can drive that monitor, in order of preference.
fn assign<T: Copy + PartialEq>(free: &[Vec<T>]) -> Vec<Option<T>> {
    /// Give monitor `i` one, moving others to another of theirs where that makes room.
    fn give<T: Copy + PartialEq>(
        i: usize,
        free: &[Vec<T>],
        tried: &mut Vec<T>,
        given: &mut [Option<T>],
    ) -> bool {
        for &c in &free[i] {
            if tried.contains(&c) {
                continue;
            }
            tried.push(c);
            let holder = given.iter().position(|g| *g == Some(c));
            if holder.is_none_or(|h| give(h, free, tried, given)) {
                given[i] = Some(c);
                return true;
            }
        }
        false
    }
    let mut given = vec![None; free.len()];
    for i in 0..free.len() {
        give(i, free, &mut Vec::new(), &mut given);
    }
    given
}

/// The part of the desktop a touch screen, tablet or virtual pointer covers: the output it is
/// `named` for (udev's `WL_OUTPUT`), else the whole desktop (`whole`) or the primary output.
fn device_area(outputs: &[OutputInfo], named: Option<&str>, whole: bool) -> Option<Rect> {
    if let Some(o) = outputs.iter().find(|o| Some(o.name.as_str()) == named) {
        return Some(o.geometry);
    }
    if !whole {
        return outputs
            .iter()
            .find(|o| o.primary)
            .or_else(|| outputs.first())
            .map(|o| o.geometry);
    }
    outputs.iter().map(|o| o.geometry).reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect::new(
            x,
            y,
            (a.x + a.w).max(b.x + b.w) - x,
            (a.y + a.h).max(b.y + b.h) - y,
        )
    })
}

/// Where an absolute event is in the desktop, for a device covering `area`.
fn place(event: &impl AbsolutePositionEvent<LibinputInputBackend>, area: Rect) -> (f64, f64) {
    (
        f64::from(area.x) + event.x_transformed(area.w),
        f64::from(area.y) + event.y_transformed(area.h),
    )
}

/// A finger's number; a device for one finger does not number it.
fn slot(slot: smithay::backend::input::TouchSlot) -> u32 {
    u32::try_from(i32::from(slot)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(name: &str, geometry: Rect, primary: bool) -> OutputInfo {
        OutputInfo {
            name: name.into(),
            identity: String::new(),
            geometry,
            mode: (geometry.w, geometry.h),
            refresh: 60_000,
            scale: 1.0,
            primary,
            usable: geometry,
        }
    }

    #[test]
    fn every_monitor_gets_a_crtc_where_there_is_a_way() {
        assert_eq!(assign(&[vec![1, 2], vec![1]]), [Some(2), Some(1)]);
        assert_eq!(
            assign(&[vec![1, 2], vec![2, 3], vec![1]]),
            [Some(2), Some(3), Some(1)],
            "through a chain of moves"
        );
        assert_eq!(assign(&[vec![1], vec![1]]), [Some(1), None]);
        assert_eq!(assign(&[vec![], vec![7]]), [None, Some(7)]);
        assert_eq!(assign::<u32>(&[]), []);
    }

    #[test]
    fn absolute_devices_cover_their_output_or_the_desktop() {
        let left = Rect::new(0, 100, 800, 600);
        let right = Rect::new(800, 0, 1000, 500);
        let outputs = [output("A", left, false), output("B", right, true)];
        assert_eq!(device_area(&outputs, Some("A"), false), Some(left));
        assert_eq!(device_area(&outputs, None, false), Some(right), "primary");
        assert_eq!(
            device_area(&outputs, Some("gone"), true),
            Some(Rect::new(0, 0, 1800, 700))
        );
        assert_eq!(device_area(&[], None, true), None);
        assert_eq!(device_area(&[], None, false), None);
    }

    #[test]
    fn a_frame_lasts_as_long_as_the_monitor_shows_it() {
        assert_eq!(frame_time(50_000), Duration::from_millis(20));
        assert_eq!(frame_time(0).as_micros(), 16_666);
        assert_eq!(frame_time(-1), frame_time(60_000));
    }
}
