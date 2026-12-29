//! The Displays page's link to the compositor (SET-006): the standard wlr-output-management
//! protocol, on a Wayland connection and a thread of its own. It reports the connected monitors
//! whenever they change and applies the arrangements the page sends.

use std::collections::HashMap;
use std::sync::mpsc;

use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use stormdesk_model::displays::{Display, Layout, Mode};
use stormdesk_proto::displays::Rotation;
use tracing::{debug, warn};
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output::Transform;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};

/// What the link tells the page.
#[derive(Debug, Clone, PartialEq)]
pub enum FromLink {
    /// The monitors that have a part of the desktop, as they are now, and the identity and connector
    /// of every connected one.
    Monitors {
        used: Vec<Display>,
        connected: Vec<(String, String)>,
    },
    /// Whether the last arrangement sent was applied.
    Applied(bool),
}

/// Why the link could not start.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("the compositor does not offer output management")]
    NoOutputManagement,
    #[error("wayland: {0}")]
    Wayland(String),
}

/// The page's end of the link: arrangements to apply go here; what the link reports arrives on
/// [`Link::events`]. Dropping it ends the link's thread.
#[derive(Debug)]
pub struct Link {
    apply: channel::Sender<Layout>,
    pub events: mpsc::Receiver<FromLink>,
}

impl Link {
    /// Ask the compositor to apply `layout`; [`FromLink::Applied`] says whether it did.
    pub fn apply(&self, layout: Layout) {
        if self.apply.send(layout).is_err() {
            warn!("the output management link has ended");
        }
    }
}

/// Start the link on `conn`.
pub fn spawn(conn: Connection) -> Result<Link, LinkError> {
    let wl = |e: &dyn std::fmt::Display| LinkError::Wayland(e.to_string());
    let (globals, queue) = registry_queue_init::<State>(&conn).map_err(|e| wl(&e))?;
    let qh = queue.handle();
    let manager: ZwlrOutputManagerV1 = globals
        .bind(&qh, 1..=3, ())
        .map_err(|_| LinkError::NoOutputManagement)?;
    let (apply, apply_rx) = channel::channel::<Layout>();
    let (events_tx, events) = mpsc::channel();
    let mut state = State {
        qh,
        manager,
        heads: Vec::new(),
        modes: HashMap::new(),
        serial: 0,
        events: events_tx,
        closed: false,
    };
    std::thread::Builder::new()
        .name("output-management".into())
        .spawn(move || {
            let mut event_loop: EventLoop<State> = match EventLoop::try_new() {
                Ok(l) => l,
                Err(e) => return warn!(%e, "output management: no event loop"),
            };
            let handle = event_loop.handle();
            if let Err(e) = WaylandSource::new(conn, queue).insert(handle.clone()) {
                return warn!(e = %e.error, "output management: watching the connection");
            }
            let added = handle.insert_source(apply_rx, |event, _, state: &mut State| match event {
                channel::Event::Msg(layout) => state.apply(&layout),
                channel::Event::Closed => state.closed = true,
            });
            if let Err(e) = added {
                return warn!(e = %e.error, "output management: watching the page");
            }
            while !state.closed {
                if let Err(e) = event_loop.dispatch(None, &mut state) {
                    warn!(%e, "output management link");
                    return;
                }
            }
            debug!("output management link done");
        })
        .map_err(|e| wl(&e))?;
    Ok(Link { apply, events })
}

/// A rotation as the protocol names it: a quarter against the clock is 90 there.
fn transform(rotation: Rotation) -> Transform {
    match rotation {
        Rotation::Normal => Transform::Normal,
        Rotation::Left => Transform::_90,
        Rotation::UpsideDown => Transform::_180,
        Rotation::Right => Transform::_270,
    }
}

struct Head {
    head: ZwlrOutputHeadV1,
    name: String,
    make: String,
    model: String,
    serial: String,
    modes: Vec<ObjectId>,
    current: Option<ObjectId>,
    position: (i32, i32),
    scale: f64,
    rotation: Rotation,
    enabled: bool,
}

impl Head {
    fn identity(&self) -> String {
        stormdesk_proto::displays::identity(&self.make, &self.model, &self.serial)
    }
}

struct ModeInfo {
    mode: ZwlrOutputModeV1,
    value: Mode,
}

struct State {
    qh: QueueHandle<State>,
    manager: ZwlrOutputManagerV1,
    heads: Vec<Head>,
    modes: HashMap<ObjectId, ModeInfo>,
    serial: u32,
    events: mpsc::Sender<FromLink>,
    closed: bool,
}

impl State {
    fn send(&mut self, e: FromLink) {
        if self.events.send(e).is_err() {
            self.closed = true;
        }
    }

    fn monitors(&self) -> Vec<Display> {
        self.heads
            .iter()
            .filter(|h| h.enabled)
            .filter_map(|h| {
                let modes: Vec<Mode> = h
                    .modes
                    .iter()
                    .filter_map(|id| self.modes.get(id).map(|m| m.value))
                    .collect();
                let mode = h
                    .current
                    .as_ref()
                    .and_then(|id| self.modes.get(id))
                    .map(|m| m.value)?;
                Some(Display {
                    connector: h.name.clone(),
                    identity: h.identity(),
                    modes,
                    mode,
                    position: h.position,
                    scale: h.scale,
                    rotation: h.rotation,
                    primary: false,
                })
            })
            .collect()
    }

    /// Send `layout` as a configuration of every head: each monitor's mode, position and scale. Those
    /// that are off stay so.
    fn apply(&mut self, layout: &Layout) {
        let mut names: Vec<&str> = self
            .heads
            .iter()
            .filter(|h| h.enabled)
            .map(|h| h.name.as_str())
            .collect();
        let mut wanted: Vec<&str> = layout
            .displays
            .iter()
            .map(|d| d.connector.as_str())
            .collect();
        names.sort_unstable();
        wanted.sort_unstable();
        if names != wanted {
            debug!(
                ?names,
                ?wanted,
                "the monitors changed under the arrangement"
            );
            return self.send(FromLink::Applied(false));
        }
        let config = self.manager.create_configuration(self.serial, &self.qh, ());
        for h in &self.heads {
            let Some(d) = layout.displays.iter().find(|d| d.connector == h.name) else {
                config.disable_head(&h.head);
                continue;
            };
            let c = config.enable_head(&h.head, &self.qh, ());
            let mode = h
                .modes
                .iter()
                .filter_map(|id| self.modes.get(id))
                .find(|m| m.value == d.mode);
            match mode {
                Some(m) => c.set_mode(&m.mode),
                None => c.set_custom_mode(d.mode.width, d.mode.height, d.mode.refresh),
            }
            c.set_position(d.position.0, d.position.1);
            c.set_scale(d.scale);
            c.set_transform(transform(d.rotation));
        }
        config.apply();
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => state.heads.push(Head {
                head,
                name: String::new(),
                make: String::new(),
                model: String::new(),
                serial: String::new(),
                modes: Vec::new(),
                current: None,
                position: (0, 0),
                scale: 1.0,
                rotation: Rotation::Normal,
                enabled: false,
            }),
            zwlr_output_manager_v1::Event::Done { serial } => {
                state.serial = serial;
                let news = FromLink::Monitors {
                    used: state.monitors(),
                    connected: state
                        .heads
                        .iter()
                        .map(|h| (h.identity(), h.name.clone()))
                        .collect(),
                };
                state.send(news);
            }
            zwlr_output_manager_v1::Event::Finished => state.closed = true,
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for State {
    fn event(
        state: &mut Self,
        head: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event;
        if let Event::Finished = event {
            if let Some(i) = state.heads.iter().position(|h| &h.head == head) {
                let h = state.heads.remove(i);
                if h.head.version() >= 3 {
                    h.head.release();
                }
            }
            return;
        }
        let Some(h) = state.heads.iter_mut().find(|h| &h.head == head) else {
            return;
        };
        match event {
            Event::Name { name } => h.name = name,
            Event::Mode { mode } => h.modes.push(mode.id()),
            Event::Enabled { enabled } => h.enabled = enabled != 0,
            Event::CurrentMode { mode } => h.current = Some(mode.id()),
            Event::Position { x, y } => h.position = (x, y),
            Event::Scale { scale } => h.scale = scale,
            Event::Transform {
                transform: WEnum::Value(t),
            } => {
                // One that is mirrored, which stormdesk's compositor does not do, counts as upright.
                h.rotation = Rotation::ALL
                    .into_iter()
                    .find(|r| transform(*r) == t)
                    .unwrap_or_default();
            }
            Event::Make { make } => h.make = make,
            Event::Model { model } => h.model = model,
            Event::SerialNumber { serial_number } => h.serial = serial_number,
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for State {
    fn event(
        state: &mut Self,
        mode: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_mode_v1::Event;
        let info = state.modes.entry(mode.id()).or_insert_with(|| ModeInfo {
            mode: mode.clone(),
            value: Mode {
                width: 0,
                height: 0,
                refresh: 0,
            },
        });
        match event {
            Event::Size { width, height } => {
                info.value.width = width;
                info.value.height = height;
            }
            Event::Refresh { refresh } => info.value.refresh = refresh,
            Event::Finished => {
                if let Some(m) = state.modes.remove(&mode.id())
                    && m.mode.version() >= 3
                {
                    m.mode.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for State {
    fn event(
        state: &mut Self,
        config: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_configuration_v1::Event;
        let ok = match event {
            Event::Succeeded => true,
            Event::Failed | Event::Cancelled => false,
            _ => return,
        };
        debug!(?event, "output configuration");
        config.destroy();
        state.send(FromLink::Applied(ok));
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: zwlr_output_configuration_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
