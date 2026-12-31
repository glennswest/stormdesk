//! DRM/KMS backend (COMP-001, COMP-021, ADR-0011, ADR-0012): the compositor on real displays and
//! input devices, without another session under it.
//!
//! - The seat ([`crate::seat`]) is the virtual terminal it was started on: it says when the user
//!   switches to another and back.
//! - Each display device ([`Card`]) found in the system ([`crate::devices`]) has its own buffers
//!   ([`crate::display`]) and drives its own connectors. Each connected monitor is an
//!   output ([`Head`]), added and removed as it is plugged in and out, in the mode the display
//!   arrangement gives it.
//! - An output is drawn when something changed, at most once per refresh of its monitor, and its
//!   clients get their frame callbacks when the monitor showed the frame.
//! - Pointers, keyboards, touchpads and touch screens ([`crate::input`]) are the compositor's
//!   input.
//!
//! Each of these is in Rust; a C library stands in for it where its feature is on (ADR-0012).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent};
use smithay::backend::session::{AsErrno, Session as _};
use smithay::output::Mode as OutputMode;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::drm::control::{
    Device as ControlDevice, Mode as KmsMode, ModeFlags, ModeTypeFlags, ResourceHandles, connector,
    crtc,
};
use smithay::reexports::rustix::fs::OFlags;
use smithay::utils::DeviceFd;
use stormdesk_proto::login::{KEEP_ENV, KEEP_TO_FRAME};
use tracing::{debug, info, warn};

use crate::arrangement::{Monitor, MonitorMode, Rotation, natural_scale};
use crate::devices::{self, Device, DeviceEvent, Kind, Properties, Retry};
use crate::display::{CardError, Screen, failed};
use crate::edid::{self, Identity};
use crate::hardware::{self, Event, Events, OUR_DISPLAYS, OUR_INPUTS, Session};
use crate::headless::{Headless, HeadlessError};
use crate::input::InputEvent;
use crate::policy::Rect;
use crate::render::Artwork;
use crate::seat::SeatEvent;
use crate::state::{OutputInfo, State};

/// How long an earlier picture may wait for the first window: longer than a slow machine takes to show the
/// greeter from a cold start (#135). Past it there is no window to wait for.
const KEEP: Duration = Duration::from_secs(30);

/// How long what the display shows already stays there (BOOT-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// Until our first frame.
    Frame,
    /// Until a window fills an output, or until this time.
    Window(Instant),
}

/// Errors starting or running the DRM/KMS backend.
#[derive(Debug, thiserror::Error)]
pub enum DrmBackendError {
    #[error("the seat: {0}")]
    Seat(String),
    #[error("finding devices: {0}")]
    Devices(std::io::Error),
    #[error("input devices of seat {0} cannot be used")]
    Input(String),
    #[error("no display device can be used; the log says why for each")]
    NoDisplay,
    #[error(transparent)]
    Compositor(#[from] HeadlessError),
}

/// A connected monitor and what drives it.
struct Head {
    connector: connector::Handle,
    crtc: crtc::Handle,
    monitor: Monitor,
    /// The kernel's modes, in the order of the monitor's.
    modes: Vec<KmsMode>,
    screen: Screen,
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
    /// It shows what another one does.
    mirrors: bool,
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
    /// Dropped before the device they use.
    heads: Vec<Head>,
    drm: DrmDevice,
    source: RegistrationToken,
}

/// The compositor on the DRM/KMS backend.
pub struct Drm {
    /// Dropped before the seat, which gives the terminal back.
    cards: Vec<Card>,
    /// The display devices there are, used or not.
    displays: BTreeMap<u64, Device>,
    comp: Headless,
    #[cfg(not(feature = "c-input"))]
    inputs: crate::input::Inputs,
    /// Where an absolute pointer was when it was opened, until there is an output to show it on.
    #[cfg(not(feature = "c-input"))]
    pointer_start: Option<InputEvent>,
    /// What watches each input device in use.
    #[cfg(not(feature = "c-input"))]
    watched: BTreeMap<u64, RegistrationToken>,
    #[cfg(feature = "c-input")]
    inputs: crate::input::c::LibinputInputs,
    session: Session,
    events: Events,
    /// New devices that are not ours to open yet.
    retry: Retry,
    art: Artwork,
    active: bool,
    /// A display device was in use at some time.
    started: bool,
    /// The compositor was asked to end.
    ended: bool,
    start: Instant,
    /// Something else is on the display, and stays there for now.
    keep: Option<Keep>,
}

/// Whether a window fills an output, but for what rounding at its scale takes.
fn filled(state: &State) -> bool {
    let outputs = state.outputs();
    state.windows().iter().any(|w| {
        outputs
            .iter()
            .filter(|o| w.output.as_ref() == Some(&o.name))
            .any(|o| w.geometry.w + 1 >= o.geometry.w && w.geometry.h + 1 >= o.geometry.h)
    })
}

impl std::fmt::Debug for Drm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drm")
            .field("comp", &self.comp)
            .field("displays", &self.displays)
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
        let session = hardware::take_seat(&mut comp, &events).map_err(DrmBackendError::Seat)?;
        let seat = session.seat();
        // Before looking at what there is, so that nothing comes unseen in between.
        hardware::watch_devices(&mut comp, &events).map_err(DrmBackendError::Devices)?;
        #[cfg(feature = "c-devices")]
        let found =
            hardware::udev_displays(&mut comp, &events, &seat).map_err(DrmBackendError::Devices)?;
        #[cfg(not(feature = "c-devices"))]
        let found = Vec::new();
        let displays = found.into_iter().map(|d: Device| (d.id, d)).collect();
        let active = session.is_active();
        #[cfg(feature = "c-input")]
        let inputs = {
            let (inputs, source) = crate::input::c::LibinputInputs::new(session.clone())
                .map_err(DrmBackendError::Input)?;
            let queue = Rc::clone(&events);
            comp.insert_source(source, move |e, (), _| {
                queue.borrow_mut().push(Event::Input(e));
            })?;
            if !active {
                // Its devices cannot be opened yet: they are when the seat becomes active.
                inputs.suspend();
            }
            inputs
        };
        info!(seat, active, OUR_DISPLAYS, OUR_INPUTS, "on the seat");
        let mut drm = Self {
            cards: Vec::new(),
            displays,
            comp,
            #[cfg(not(feature = "c-input"))]
            inputs: crate::input::Inputs::default(),
            #[cfg(not(feature = "c-input"))]
            pointer_start: None,
            #[cfg(not(feature = "c-input"))]
            watched: BTreeMap::new(),
            #[cfg(feature = "c-input")]
            inputs,
            session,
            events,
            retry: Retry::default(),
            art: Artwork::new(),
            active,
            started: false,
            ended: false,
            start: Instant::now(),
            keep: std::env::var_os(KEEP_ENV).map(|until| {
                if until == KEEP_TO_FRAME {
                    Keep::Frame
                } else {
                    Keep::Window(Instant::now() + KEEP)
                }
            }),
        };
        if matches!(drm.keep, Some(Keep::Window(_))) {
            // The window that comes takes the place of what is there: it does not fade in.
            drm.comp.state_mut().hold_still();
        }
        if active {
            drm.look_for_devices();
            drm.check_displays()?;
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

    /// Run until the user has logged out (SESS-004) or the process is asked to end.
    pub fn run(&mut self) -> Result<(), DrmBackendError> {
        while !self.ended && !self.comp.state_mut().logged_out() {
            self.dispatch(Duration::from_secs(1))?;
        }
        info!("ending");
        Ok(())
    }

    /// Handle what clients and devices sent, waiting up to `timeout`, and draw the outputs that
    /// are due.
    pub fn dispatch(&mut self, timeout: Duration) -> Result<(), DrmBackendError> {
        self.comp.dispatch(self.wait(timeout))?;
        let events = std::mem::take(&mut *self.events.borrow_mut());
        let mut changed = self.comp.take_changed();
        for event in events {
            changed |= !matches!(event, Event::Shown(..));
            match event {
                Event::Shown(card, crtc) => self.shown(card, crtc),
                #[cfg(not(feature = "c-input"))]
                Event::Readable(id) => self.read_input(id),
                #[cfg(feature = "c-input")]
                Event::Input(e) => {
                    let leds = self.comp.state().leds();
                    if let Some(e) = self.inputs.translate(e, leds) {
                        self.input(e);
                    }
                }
                Event::Seat(e) => self.seat_event(e)?,
                Event::Device(e) => self.device_event(e),
            }
        }
        if self.active {
            let due = self.retry.due(Instant::now());
            if !due.is_empty() {
                for device in &due {
                    self.use_device(device);
                }
                self.check_displays()?;
                changed = true;
            }
        }
        #[cfg(not(feature = "c-input"))]
        {
            let mut ended = Vec::new();
            changed |= self.inputs.settle(Instant::now(), &mut ended);
            for event in ended {
                self.input(event);
            }
        }
        changed |= self.comp.state_mut().end_sign(Instant::now());
        // Only from the terminal that is shown: nothing in the background takes the display.
        if let Some(vt) = self.comp.state_mut().take_vt_request()
            && self.active
            && let Err(e) = self.session.change_vt(vt)
        {
            warn!(vt, %e, "switching virtual terminal");
        }
        if let Some(leds) = self.comp.state_mut().take_leds() {
            self.inputs.show_leds(leds);
        }
        if changed {
            self.follow_modes();
            self.art.forget_closed(self.comp.state());
            for head in self.cards.iter_mut().flat_map(|c| &mut c.heads) {
                head.stale = true;
            }
        }
        #[cfg(not(feature = "c-input"))]
        if !self.comp.state().outputs().is_empty()
            && let Some(at) = self.pointer_start.take()
        {
            self.input(at);
        }
        self.draw_due();
        self.comp.flush()?;
        Ok(())
    }

    /// How long the event loop may sleep: until the next output is due or a device is to be tried
    /// again, or `limit`.
    fn wait(&self, limit: Duration) -> Duration {
        if !self.active {
            return limit;
        }
        let now = Instant::now();
        #[cfg(not(feature = "c-input"))]
        let settles = self.inputs.next();
        #[cfg(feature = "c-input")]
        let settles = None;
        self.cards
            .iter()
            .flat_map(|c| &c.heads)
            .filter(|h| h.stale && !h.in_flight)
            .map(|h| h.next)
            .chain(self.retry.next())
            .chain(settles)
            .chain(self.comp.state().sign_ends())
            .map(|t| t.saturating_duration_since(now))
            .fold(limit, Duration::min)
    }

    fn seat_event(&mut self, event: SeatEvent) -> Result<(), DrmBackendError> {
        match event {
            SeatEvent::Leave => {
                if self.active {
                    info!("the seat went to another session");
                    self.active = false;
                    self.suspend_inputs();
                    self.comp.state_mut().touch_cancel();
                    self.retry = Retry::default();
                    for card in &mut self.cards {
                        card.drm.pause();
                    }
                }
                hardware::left(&self.session);
            }
            SeatEvent::Taken => {
                // It may have been left again since, which is told next.
                if self.active || !hardware::taken(&self.session) {
                    return Ok(());
                }
                info!("the seat is ours");
                self.active = true;
                self.resume_inputs();
                let now = Instant::now();
                // A compositor that started behind another has had no display to keep anything on.
                if let Some(Keep::Window(end)) = &mut self.keep {
                    *end = now + KEEP;
                }
                for card in &mut self.cards {
                    if let Err(e) = card.drm.activate(false) {
                        warn!(%e, "taking a display device back");
                    }
                    for head in &mut card.heads {
                        if let Err(e) = head.screen.reset() {
                            warn!(output = head.monitor.connector, %e, "taking an output back");
                        }
                        head.in_flight = false;
                        head.next = now;
                    }
                }
                // Monitors may have been plugged in and out meanwhile.
                for i in 0..self.cards.len() {
                    self.scan(i);
                }
                self.look_for_devices();
                self.check_displays()?;
            }
            SeatEvent::End => self.ended = true,
        }
        Ok(())
    }

    fn device_event(&mut self, event: DeviceEvent) {
        match event {
            DeviceEvent::Added(device) => {
                if device.kind == Kind::Display {
                    self.displays.insert(device.id, device.clone());
                }
                if self.active {
                    self.use_device(&device);
                }
            }
            DeviceEvent::Changed(device) => {
                if self.active
                    && let Some(i) = self.cards.iter().position(|c| c.id == device.id)
                {
                    self.scan(i);
                }
            }
            DeviceEvent::Removed(device) => self.removed(device.id),
            // Looked for when the seat is ours again, where it is not.
            DeviceEvent::Lost if self.active => {
                warn!("messages about devices were lost: looking at them all");
                self.look_for_devices();
                for i in 0..self.cards.len() {
                    self.scan(i);
                }
            }
            DeviceEvent::Lost => {}
        }
    }

    fn removed(&mut self, id: u64) {
        self.retry.forget(id);
        self.displays.remove(&id);
        #[cfg(not(feature = "c-input"))]
        self.close_input(id);
        if let Some(i) = self.cards.iter().position(|c| c.id == id) {
            let card = self.cards.remove(i);
            for head in &card.heads {
                self.comp.state_mut().remove_output(&head.monitor.connector);
            }
            self.close_card(card);
        }
    }

    /// Use every device there is that is not in use yet, and let go of those that are gone.
    fn look_for_devices(&mut self) {
        if OUR_DISPLAYS {
            let there = devices::present(Kind::Display);
            let gone: Vec<u64> = self
                .displays
                .keys()
                .copied()
                .filter(|id| !there.iter().any(|d| d.id == *id))
                .collect();
            for id in gone {
                self.removed(id);
            }
            self.displays = there.into_iter().map(|d| (d.id, d)).collect();
        }
        for device in self.displays.clone().into_values() {
            self.use_device(&device);
        }
        #[cfg(not(feature = "c-input"))]
        {
            let there = devices::present(Kind::Input);
            for id in self.inputs.ids() {
                if !there.iter().any(|d| d.id == id) {
                    self.close_input(id);
                }
            }
            for device in &there {
                self.use_device(device);
            }
        }
    }

    /// An error where no display device ever could be used, nor may be soon.
    fn check_displays(&mut self) -> Result<(), DrmBackendError> {
        let waiting = |id: &u64| self.retry.waits(*id);
        if !self.cards.is_empty() {
            self.started = true;
        } else if self.started {
            // The session outlives its displays: they may be plugged in again.
            debug!("no display device left");
        } else if !self.displays.keys().any(waiting) {
            return Err(DrmBackendError::NoDisplay);
        }
        Ok(())
    }

    /// Start using `device`. One that may not be opened yet is tried again for a while.
    fn use_device(&mut self, device: &Device) {
        let (denied, why) = match device.kind {
            Kind::Display => match self.open_card(device) {
                Ok(()) => (false, None),
                Err(e) => (e.denied, Some(e.to_string())),
            },
            #[cfg(not(feature = "c-input"))]
            Kind::Input => match self.open_input(device) {
                Ok(()) => (false, None),
                Err(e) => (
                    matches!(e, crate::input::OpenError::Denied),
                    Some(e.to_string()),
                ),
            },
            #[cfg(feature = "c-input")]
            Kind::Input => (false, None),
        };
        if denied && self.retry.again(device, Instant::now()) {
            return;
        }
        self.retry.forget(device.id);
        if let Some(why) = why {
            warn!(path = %device.path.display(), why, "device not used");
        }
    }

    /// Use a display device.
    fn open_card(&mut self, device: &Device) -> Result<(), CardError> {
        if self.cards.iter().any(|c| c.id == device.id)
            || !Properties::of(device.id).on_first_seat()
        {
            return Ok(());
        }
        let card = self.try_open_card(device)?;
        self.cards.push(card);
        self.scan(self.cards.len() - 1);
        Ok(())
    }

    fn try_open_card(&mut self, device: &Device) -> Result<Card, CardError> {
        let (id, path) = (device.id, &device.path);
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
        let fd = self.session.open(path, flags).map_err(|e| CardError {
            // EPERM and EACCES.
            denied: matches!(e.as_errno(), Some(1 | 13)),
            ..failed("opening")(e)
        })?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let (drm, notifier) =
            DrmDevice::new(fd, self.keep.is_none()).map_err(failed("mode setting"))?;
        let queue = Rc::clone(&self.events);
        let source = self
            .comp
            .insert_source(notifier, move |e, _, _| match e {
                DrmEvent::VBlank(crtc) => queue.borrow_mut().push(Event::Shown(id, crtc)),
                DrmEvent::Error(e) => warn!(%e, "display device"),
            })
            .map_err(failed("events"))?;
        info!(path = %path.display(), atomic = drm.is_atomic(), "display device");
        Ok(Card {
            id,
            heads: Vec::new(),
            drm,
            source,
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
                Some(m) => head.screen.use_mode(*m),
                None => Err(CardError {
                    what: "setting the mode",
                    why: "the monitor does not have it".into(),
                    denied: false,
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
        if let Err(e) = head.screen.shown() {
            warn!(output = head.monitor.connector, %e, "a frame was shown");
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
        // BOOT-010.
        if let Some(Keep::Window(end)) = self.keep
            && now < end
            && !filled(state)
        {
            for head in self.cards.iter_mut().flat_map(|c| &mut c.heads) {
                head.next = now + head.frame();
            }
            return;
        }
        // A display may be ours to open only later.
        if self.cards.iter().any(|c| !c.heads.is_empty()) {
            self.keep = None;
        }
        for card in &mut self.cards {
            for head in &mut card.heads {
                if !head.stale || head.in_flight || now < head.next {
                    continue;
                }
                let name = &head.monitor.connector;
                head.next = now + head.frame();
                let mirrored = state.mirrored_on(name);
                if head.mirrors != mirrored.is_some() {
                    head.mirrors = mirrored.is_some();
                    if head.mirrors {
                        info!(output = name, "monitor mirrors another");
                    } else {
                        info!(output = name, "monitor mirrors no more");
                    }
                }
                let drawn = if let Some((source, size)) = mirrored {
                    head.screen
                        .mirror(&mut self.art, state, (source.as_str(), name.as_str()), size)
                } else if state.output_named(name).is_some() {
                    head.screen.draw(&mut self.art, state, name)
                } else {
                    // Not used now (COMP-027).
                    head.screen.turn_off().map(|()| false)
                };
                match drawn {
                    Ok(queued) => {
                        head.stale = head.screen.is_fading();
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

    /// Use an input device.
    #[cfg(not(feature = "c-input"))]
    fn open_input(&mut self, device: &Device) -> Result<(), crate::input::OpenError> {
        use std::os::fd::AsFd;

        let leds = self.comp.state().leds();
        let Some(file) = self.inputs.open(device, &mut self.session, leds)? else {
            return Ok(());
        };
        if let Some(at) = file.take_start() {
            self.pointer_start = Some(at);
        }
        match hardware::watch_input(&mut self.comp, &self.events, device.id, file.as_fd()) {
            Ok(token) => {
                self.watched.insert(device.id, token);
                Ok(())
            }
            Err(e) => {
                self.close_input(device.id);
                Err(crate::input::OpenError::Failed(e.to_string()))
            }
        }
    }

    /// Stop using an input device, if it is in use.
    #[cfg(not(feature = "c-input"))]
    fn close_input(&mut self, id: u64) {
        if let Some(token) = self.watched.remove(&id) {
            self.comp.remove_source(token);
        }
        let mut events = Vec::new();
        self.inputs.close(id, &mut self.session, &mut events);
        for event in events {
            self.input(event);
        }
    }

    #[cfg(not(feature = "c-input"))]
    fn read_input(&mut self, id: u64) {
        let mut events = Vec::new();
        self.inputs.set_pointing(self.comp.state().pointing());
        let there = self.inputs.read(id, &mut events);
        for event in events {
            self.input(event);
        }
        if !there {
            self.close_input(id);
        }
    }

    /// Close the input devices: they are another session's now.
    fn suspend_inputs(&mut self) {
        #[cfg(not(feature = "c-input"))]
        for id in self.inputs.ids() {
            self.close_input(id);
        }
        #[cfg(feature = "c-input")]
        self.inputs.suspend();
    }

    /// Have the input devices again. Ours are looked for with the others.
    fn resume_inputs(&mut self) {
        #[cfg(feature = "c-input")]
        if !self.inputs.resume() {
            warn!("input devices did not all come back");
        }
    }

    /// Do what the user did.
    fn input(&mut self, event: InputEvent) {
        #[cfg(not(feature = "c-input"))]
        if matches!(event, InputEvent::Motion { .. } | InputEvent::Place { .. }) {
            self.pointer_start = None;
        }
        let state = self.comp.state_mut();
        match event {
            InputEvent::Key {
                code,
                pressed,
                time,
            } => state.key(code, pressed, time),
            InputEvent::Motion { dx, dy, time } => {
                let (x, y) = state.pointer_position();
                state.pointer_motion((x + dx, y + dy), time);
            }
            InputEvent::Place { at, output, time } => {
                if let Some(area) = device_area(&state.outputs(), output.as_deref(), true) {
                    state.pointer_motion(place(at, area), time);
                }
            }
            InputEvent::Button {
                code,
                pressed,
                time,
            } => state.pointer_button(code, pressed, time),
            InputEvent::Scroll {
                source,
                horizontal,
                vertical,
                time,
            } => state.pointer_scroll(source, horizontal, vertical, time),
            InputEvent::TouchDown {
                finger,
                at,
                output,
                time,
            } => {
                if let Some(area) = device_area(&state.outputs(), output.as_deref(), false) {
                    state.touch_down(finger, place(at, area), time);
                }
            }
            InputEvent::TouchMotion {
                finger,
                at,
                output,
                time,
            } => {
                if let Some(area) = device_area(&state.outputs(), output.as_deref(), false) {
                    state.touch_motion(finger, place(at, area), time);
                }
            }
            InputEvent::TouchUp { finger, time } => state.touch_up(finger, time),
            InputEvent::TouchCancel => state.touch_cancel(),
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
        if state.output_named(name).is_none() {
            return Err(CardError {
                what: "arranging it",
                why: "it has no output".into(),
                denied: false,
            });
        }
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
                denied: false,
            })?;
        let screen = Screen::new(&mut self.drm, crtc, found.connector, kms_mode)?;
        info!(output = name, ?mode, "monitor driven");
        Ok(Head {
            connector: found.connector,
            crtc,
            monitor: found.monitor,
            modes: found.modes,
            screen,
            mode,
            refused: None,
            stale: true,
            in_flight: false,
            next: Instant::now(),
            failing: false,
            mirrors: false,
        })
    }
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
    drm: &impl ControlDevice,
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
    // COMP-025.
    let scale = natural_scale(modes[0].0.size(), info.size());
    debug!(output = name, size = ?info.size(), scale, "a monitor and its size in mm");
    let (monitor_modes, modes) = modes.into_iter().unzip();
    Some(Connected {
        connector: handle,
        monitor: Monitor {
            connector: name,
            make: identity.make,
            model: identity.model,
            serial: identity.serial,
            modes: monitor_modes,
            scale,
        },
        modes,
        crtcs,
    })
}

/// A monitor, what drives it, and the mode it starts in.
#[derive(Debug, Clone, Copy)]
pub struct FirstMode {
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub mode: KmsMode,
    /// What it is drawn at (COMP-025).
    pub scale: f64,
}

/// The monitors of a display device nobody uses, each as this backend starts it: a program that
/// shows something before does it the same way (BOOT-010).
pub fn heads(device: &impl ControlDevice) -> std::io::Result<Vec<FirstMode>> {
    let resources = device.resource_handles()?;
    let found: Vec<Connected> = resources
        .connectors()
        .iter()
        .filter_map(|c| connected(device, &resources, *c))
        .collect();
    let free: Vec<_> = found.iter().map(|f| f.crtcs.clone()).collect();
    let heads = found.iter().zip(assign(&free)).filter_map(|(f, crtc)| {
        Some(FirstMode {
            connector: f.connector,
            crtc: crtc?,
            mode: *f.modes.first()?,
            scale: f.monitor.scale,
        })
    });
    Ok(heads.collect())
}

/// The value of a connector's property.
fn property(drm: &impl ControlDevice, connector: connector::Handle, name: &str) -> Option<u64> {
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

/// The part of the desktop, and how it is turned on its monitor, that a touch screen, tablet or virtual pointer covers: the output it is
/// `named` for (udev's `WL_OUTPUT`), else the whole desktop (`whole`) or the primary output.
fn device_area(
    outputs: &[OutputInfo],
    named: Option<&str>,
    whole: bool,
) -> Option<(Rect, Rotation)> {
    if let Some(o) = outputs.iter().find(|o| Some(o.name.as_str()) == named) {
        return Some((o.geometry, o.rotation));
    }
    if !whole {
        return outputs
            .iter()
            .find(|o| o.primary)
            .or_else(|| outputs.first())
            .map(|o| (o.geometry, o.rotation));
    }
    let all = outputs.iter().map(|o| o.geometry).reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect::new(
            x,
            y,
            (a.x + a.w).max(b.x + b.w) - x,
            (a.y + a.h).max(b.y + b.h) - y,
        )
    })?;
    Some((all, Rotation::Normal))
}

/// Where the place `at` (from 0 to 1 across and down) of a device covering `area` is.
fn place(at: (f64, f64), (area, rotation): (Rect, Rotation)) -> (f64, f64) {
    let at = rotation.upright(at);
    (
        f64::from(area.x) + at.0 * f64::from(area.w),
        f64::from(area.y) + at.1 * f64::from(area.h),
    )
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
            rotation: Rotation::Normal,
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
        let upright = |r| Some((r, Rotation::Normal));
        assert_eq!(device_area(&outputs, Some("A"), false), upright(left));
        assert_eq!(
            device_area(&outputs, None, false),
            upright(right),
            "primary"
        );
        assert_eq!(
            device_area(&outputs, Some("gone"), true),
            upright(Rect::new(0, 0, 1800, 700))
        );
        assert_eq!(device_area(&[], None, true), None);
        assert_eq!(device_area(&[], None, false), None);
        assert_eq!(
            place((0.5, 0.25), (right, Rotation::Normal)),
            (1300.0, 125.0)
        );
        // COMP-029: a finger at the bottom left of a monitor whose picture is turned left is at its top left.
        let corner = place((0.0, 1.0), (right, Rotation::Left));
        assert_eq!(corner, (f64::from(right.x), f64::from(right.y)));
    }

    #[test]
    fn a_frame_lasts_as_long_as_the_monitor_shows_it() {
        assert_eq!(frame_time(50_000), Duration::from_millis(20));
        assert_eq!(frame_time(0).as_micros(), 16_666);
        assert_eq!(frame_time(-1), frame_time(60_000));
    }
}
