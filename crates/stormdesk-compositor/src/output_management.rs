//! Output management (SET-006, COMP-015; #43): the standard wlr-output-management protocol,
//! through which the settings app's Displays page sees the connected monitors (their identity,
//! modes, position and scale) and tries an arrangement out before the user keeps it.
//!
//! An applied configuration places exactly the connected monitors, so it becomes the
//! arrangement in use ahead of the user's saved ones until the saved arrangements are read again
//! ([`State::set_arrangements`]); the Displays page writes the user's file when the user keeps
//! it. A monitor that is not used, or mirrors another (COMP-027), is a head that is off. Turning one
//! on or off and rotating one are not offered: a configuration that asks for either fails, as the
//! protocol lets a compositor answer.
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use smithay::reexports::wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_output::Transform;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use tracing::{debug, warn};

use crate::arrangement::{Arrangement, MonitorMode, Placement, Rotation};
use crate::state::State;

/// The protocol version served: 3 (make, model and serial; release requests).
const VERSION: u32 = 3;

/// A monitor as the protocol shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadState {
    pub connector: String,
    pub identity: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub modes: Vec<MonitorMode>,
    /// Whether it has a part of the desktop. What follows says nothing for one that has none.
    pub enabled: bool,
    pub current: MonitorMode,
    /// Logical pixels.
    pub position: (i32, i32),
    pub scale: f64,
    pub rotation: Rotation,
    pub primary: bool,
}

impl HeadState {
    fn description(&self) -> String {
        let id = &self.identity;
        if id.is_empty() {
            self.connector.clone()
        } else {
            format!("{id} ({})", self.connector)
        }
    }
}

/// One client's view: its manager, the heads it was sent and what they last said.
struct Instance {
    manager: ZwlrOutputManagerV1,
    heads: Vec<SentHead>,
}

struct SentHead {
    head: ZwlrOutputHeadV1,
    modes: Vec<ZwlrOutputModeV1>,
    state: HeadState,
}

impl SentHead {
    fn finish(&self) {
        for m in &self.modes {
            m.finished();
        }
        self.head.finished();
    }

    fn mode_object(&self, mode: MonitorMode) -> Option<&ZwlrOutputModeV1> {
        let i = self.state.modes.iter().position(|m| *m == mode)?;
        self.modes.get(i)
    }
}

/// The protocol's global and the clients bound to it.
#[derive(Default)]
pub struct OutputManagementState {
    instances: Vec<Instance>,
    /// The serial of the heads last sent; a configuration made against an older one is
    /// cancelled.
    serial: u32,
    /// What the heads last were, for new clients and for telling what changed.
    current: Vec<HeadState>,
    _global: Option<GlobalId>,
}

impl std::fmt::Debug for OutputManagementState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputManagementState")
            .field("clients", &self.instances.len())
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

impl OutputManagementState {
    pub fn new(dh: &DisplayHandle) -> Self {
        Self {
            _global: Some(dh.create_global::<State, ZwlrOutputManagerV1, ()>(VERSION, ())),
            ..Self::default()
        }
    }

    /// Tell every client what changed since it was last told: monitors gone, new ones, and the
    /// mode, position and scale of the others; then a `done` with a new serial.
    pub fn update(&mut self, dh: &DisplayHandle, heads: Vec<HeadState>) {
        if heads == self.current {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        self.current = heads;
        self.instances.retain(|i| i.manager.is_alive());
        for inst in &mut self.instances {
            let Some(client) = inst.manager.client() else {
                continue;
            };
            // Gone, or changed in what a head cannot say again (its modes, its identity): the
            // head is finished, and a new one is sent for a monitor still there.
            inst.heads.retain(|h| {
                let keep = h.head.is_alive()
                    && self.current.iter().any(|c| {
                        c.connector == h.state.connector
                            && c.identity == h.state.identity
                            && c.modes == h.state.modes
                    });
                if !keep && h.head.is_alive() {
                    h.finish();
                }
                keep
            });
            for c in &self.current {
                match inst
                    .heads
                    .iter_mut()
                    .find(|h| h.state.connector == c.connector)
                {
                    Some(h) => send_changes(h, c),
                    None => {
                        if let Some(h) = send_head(dh, &client, &inst.manager, c) {
                            inst.heads.push(h);
                        }
                    }
                }
            }
            inst.manager.done(self.serial);
        }
    }
}

/// A new head with all it says, as the protocol orders it.
fn send_head(
    dh: &DisplayHandle,
    client: &Client,
    manager: &ZwlrOutputManagerV1,
    c: &HeadState,
) -> Option<SentHead> {
    let version = manager.version();
    let head = match client.create_resource::<ZwlrOutputHeadV1, String, State>(
        dh,
        version,
        c.connector.clone(),
    ) {
        Ok(h) => h,
        Err(e) => {
            warn!(%e, "no output head for a client");
            return None;
        }
    };
    manager.head(&head);
    head.name(c.connector.clone());
    head.description(c.description());
    let mut modes = Vec::with_capacity(c.modes.len());
    for (i, m) in c.modes.iter().enumerate() {
        let Ok(mode) = client.create_resource::<ZwlrOutputModeV1, (String, MonitorMode), State>(
            dh,
            version,
            (c.connector.clone(), *m),
        ) else {
            continue;
        };
        head.mode(&mode);
        mode.size(m.width, m.height);
        mode.refresh(m.refresh);
        if i == 0 {
            mode.preferred();
        }
        modes.push(mode);
    }
    head.enabled(c.enabled.into());
    let sent = SentHead {
        head,
        modes,
        state: c.clone(),
    };
    if c.enabled {
        send_use(&sent, c);
    }
    if version >= 2 {
        sent.head.make(c.make.clone());
        sent.head.model(c.model.clone());
        sent.head.serial_number(c.serial.clone());
    }
    Some(sent)
}

/// A rotation as the protocol names it.
fn transform(rotation: Rotation) -> Transform {
    match rotation {
        Rotation::Normal => Transform::Normal,
        Rotation::Left => Transform::_90,
        Rotation::UpsideDown => Transform::_180,
        Rotation::Right => Transform::_270,
    }
}

/// The mode, position, rotation and scale of a head that is on.
fn send_use(h: &SentHead, c: &HeadState) {
    if let Some(m) = h.mode_object(c.current) {
        h.head.current_mode(m);
    }
    h.head.position(c.position.0, c.position.1);
    h.head.transform(transform(c.rotation));
    h.head.scale(c.scale);
}

/// What changed of whether a head is on, and of its mode, position and scale.
fn send_changes(h: &mut SentHead, c: &HeadState) {
    if c.enabled != h.state.enabled {
        h.head.enabled(c.enabled.into());
        if c.enabled {
            send_use(h, c);
        }
        h.state = c.clone();
        return;
    }
    if !c.enabled {
        h.state = c.clone();
        return;
    }
    if c.current != h.state.current
        && let Some(m) = h.mode_object(c.current)
    {
        h.head.current_mode(m);
    }
    if c.position != h.state.position {
        h.head.position(c.position.0, c.position.1);
    }
    if c.rotation != h.state.rotation {
        h.head.transform(transform(c.rotation));
    }
    if c.scale != h.state.scale {
        h.head.scale(c.scale);
    }
    h.state = c.clone();
}

/// A configuration a client is building.
#[derive(Debug, Default)]
pub struct Configuration {
    serial: u32,
    heads: Vec<(String, Arc<Mutex<HeadSettings>>)>,
    disabled: Vec<String>,
    used: bool,
}

/// What a configuration asks of one head.
#[derive(Debug, Default)]
pub struct HeadSettings {
    connector: String,
    mode: Option<MonitorMode>,
    /// A custom mode: size and refresh (0: any).
    custom: Option<(i32, i32, i32)>,
    position: Option<(i32, i32)>,
    scale: Option<f64>,
    transform: Option<Transform>,
}

/// Why a configuration cannot be applied.
fn arrangement_for(
    heads: &[HeadState],
    config: &Configuration,
) -> Result<Arrangement, &'static str> {
    let mut monitor = Vec::with_capacity(heads.len());
    for h in heads {
        match (h.enabled, config.disabled.contains(&h.connector)) {
            (true, true) => return Err("turning a monitor off is not offered"),
            (false, false) => return Err("turning a monitor on is not offered"),
            (false, true) => continue,
            (true, false) => {}
        }
        let Some((_, settings)) = config.heads.iter().find(|(c, _)| *c == h.connector) else {
            return Err("a head is not configured");
        };
        let Ok(s) = settings.lock() else {
            return Err("a head's settings are unreadable");
        };
        let rotation = match s.transform {
            None => h.rotation,
            Some(t) => Rotation::ALL
                .into_iter()
                .find(|r| transform(*r) == t)
                .ok_or("a mirrored picture is not offered")?,
        };
        let mode = match (s.mode, s.custom) {
            (Some(m), _) => m,
            (None, Some((w, ht, r))) => *h
                .modes
                .iter()
                .find(|m| m.size() == (w, ht) && (r == 0 || m.refresh == r))
                .ok_or("a custom mode the monitor does not offer")?,
            (None, None) => h.current,
        };
        let (x, y) = s.position.unwrap_or(h.position);
        let named_by_identity = !h.identity.is_empty();
        monitor.push(Placement {
            identity: named_by_identity.then(|| h.identity.clone()),
            connector: (!named_by_identity).then(|| h.connector.clone()),
            x,
            y,
            scale: Some(s.scale.unwrap_or(h.scale)),
            width: Some(mode.width),
            height: Some(mode.height),
            refresh: Some(mode.refresh),
            rotation,
            primary: h.primary,
        });
    }
    Ok(Arrangement { monitor })
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let om = state.output_management_mut();
        let heads = om
            .current
            .iter()
            .filter_map(|c| send_head(dh, client, &manager, c))
            .collect();
        manager.done(om.serial);
        om.instances.push(Instance { manager, heads });
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        manager: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    Mutex::new(Configuration {
                        serial,
                        ..Configuration::default()
                    }),
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                state
                    .output_management_mut()
                    .instances
                    .retain(|i| &i.manager != manager);
                manager.finished();
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, manager: &ZwlrOutputManagerV1, _: &()) {
        state
            .output_management_mut()
            .instances
            .retain(|i| &i.manager != manager);
    }
}

impl Dispatch<ZwlrOutputHeadV1, String> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        head: &ZwlrOutputHeadV1,
        request: zwlr_output_head_v1::Request,
        _: &String,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_head_v1::Request::Release = request {
            for i in &mut state.output_management_mut().instances {
                i.heads.retain(|h| &h.head != head);
            }
        }
    }
}

impl Dispatch<ZwlrOutputModeV1, (String, MonitorMode)> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputModeV1,
        _: zwlr_output_mode_v1::Request,
        _: &(String, MonitorMode),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // Release: the mode object goes; nothing is kept for it.
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, Mutex<Configuration>> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        config: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &Mutex<Configuration>,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_v1::{Error, Request};
        let Ok(mut c) = data.lock() else {
            return;
        };
        match request {
            Request::EnableHead { id, head } => {
                let Some(connector) = head.data::<String>().cloned() else {
                    return;
                };
                if c.used {
                    config.post_error(Error::AlreadyUsed, "the configuration was used");
                    return;
                }
                if c.heads.iter().any(|(h, _)| *h == connector) || c.disabled.contains(&connector) {
                    config.post_error(Error::AlreadyConfiguredHead, "the head is configured");
                    return;
                }
                let settings = Arc::new(Mutex::new(HeadSettings {
                    connector: connector.clone(),
                    ..HeadSettings::default()
                }));
                data_init.init(id, settings.clone());
                c.heads.push((connector, settings));
            }
            Request::DisableHead { head } => {
                let Some(connector) = head.data::<String>().cloned() else {
                    return;
                };
                if c.used {
                    config.post_error(Error::AlreadyUsed, "the configuration was used");
                    return;
                }
                if c.heads.iter().any(|(h, _)| *h == connector) || c.disabled.contains(&connector) {
                    config.post_error(Error::AlreadyConfiguredHead, "the head is configured");
                    return;
                }
                c.disabled.push(connector);
            }
            Request::Apply | Request::Test => {
                if c.used {
                    config.post_error(Error::AlreadyUsed, "the configuration was used");
                    return;
                }
                c.used = true;
                let apply = matches!(request, Request::Apply);
                let om = state.output_management_mut();
                if c.serial != om.serial {
                    config.cancelled();
                    return;
                }
                let heads = om.current.clone();
                if heads.iter().any(|h| {
                    !c.heads.iter().any(|(n, _)| *n == h.connector)
                        && !c.disabled.contains(&h.connector)
                }) {
                    config.post_error(Error::UnconfiguredHead, "every head must be configured");
                    return;
                }
                match arrangement_for(&heads, &c) {
                    Ok(arrangement) => {
                        if apply {
                            debug!(?arrangement, "output configuration applied");
                            state.apply_arrangement(arrangement);
                        }
                        config.succeeded();
                    }
                    Err(why) => {
                        debug!(why, "output configuration failed");
                        config.failed();
                    }
                }
            }
            Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, Arc<Mutex<HeadSettings>>> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &Arc<Mutex<HeadSettings>>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_head_v1::{Error, Request};
        let Ok(mut s) = data.lock() else {
            return;
        };
        let already = |resource: &ZwlrOutputConfigurationHeadV1| {
            resource.post_error(Error::AlreadySet, "already set");
        };
        match request {
            Request::SetMode { mode } => {
                if s.mode.is_some() || s.custom.is_some() {
                    return already(resource);
                }
                match mode.data::<(String, MonitorMode)>() {
                    Some((connector, m)) if *connector == s.connector => s.mode = Some(*m),
                    _ => resource.post_error(Error::InvalidMode, "a mode of another head"),
                }
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                if s.mode.is_some() || s.custom.is_some() {
                    return already(resource);
                }
                if width <= 0 || height <= 0 || refresh < 0 {
                    resource.post_error(Error::InvalidCustomMode, "not a mode");
                    return;
                }
                s.custom = Some((width, height, refresh));
            }
            Request::SetPosition { x, y } => {
                if s.position.is_some() {
                    return already(resource);
                }
                s.position = Some((x, y));
            }
            Request::SetTransform { transform } => {
                if s.transform.is_some() {
                    return already(resource);
                }
                match transform {
                    WEnum::Value(t) => s.transform = Some(t),
                    WEnum::Unknown(_) => {
                        resource.post_error(Error::InvalidTransform, "not a transform");
                    }
                }
            }
            Request::SetScale { scale } => {
                if s.scale.is_some() {
                    return already(resource);
                }
                if !(scale.is_finite() && scale > 0.0) {
                    resource.post_error(Error::InvalidScale, "not a positive scale");
                    return;
                }
                s.scale = Some(scale);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(connector: &str, identity: &str) -> HeadState {
        HeadState {
            connector: connector.into(),
            identity: identity.into(),
            make: String::new(),
            model: String::new(),
            serial: String::new(),
            modes: vec![(1920, 1080).into(), (1280, 720).into()],
            enabled: true,
            current: (1920, 1080).into(),
            position: (0, 0),
            scale: 1.0,
            rotation: Rotation::Normal,
            primary: connector == "A",
        }
    }

    fn settings(
        connector: &str,
        f: impl FnOnce(&mut HeadSettings),
    ) -> (String, Arc<Mutex<HeadSettings>>) {
        let mut s = HeadSettings {
            connector: connector.into(),
            ..HeadSettings::default()
        };
        f(&mut s);
        (connector.into(), Arc::new(Mutex::new(s)))
    }

    #[test]
    fn a_configuration_becomes_an_arrangement_of_exactly_the_heads() {
        let heads = [head("A", "Maker A 1"), head("B", "")];
        let config = Configuration {
            heads: vec![
                settings("A", |s| s.scale = Some(1.5)),
                settings("B", |s| {
                    s.position = Some((1280, -200));
                    s.custom = Some((1280, 720, 0));
                }),
            ],
            ..Configuration::default()
        };
        let a = arrangement_for(&heads, &config).unwrap();
        assert_eq!(a.monitor[0].identity.as_deref(), Some("Maker A 1"));
        assert_eq!(
            (a.monitor[0].scale, a.monitor[0].primary),
            (Some(1.5), true)
        );
        assert_eq!(a.monitor[1].connector.as_deref(), Some("B"));
        assert_eq!((a.monitor[1].x, a.monitor[1].y), (1280, -200));
        assert_eq!(
            (a.monitor[1].width, a.monitor[1].refresh),
            (Some(1280), Some(60_000))
        );
    }

    #[test]
    fn what_is_not_offered_fails() {
        let heads = [head("A", "a")];
        let with = |f: fn(&mut HeadSettings)| Configuration {
            heads: vec![settings("A", f)],
            ..Configuration::default()
        };
        let turned = arrangement_for(&heads, &with(|s| s.transform = Some(Transform::_90)));
        assert_eq!(turned.unwrap().monitor[0].rotation, Rotation::Left);
        assert!(
            arrangement_for(&heads, &with(|s| s.transform = Some(Transform::Flipped))).is_err()
        );
        assert!(arrangement_for(&heads, &with(|s| s.custom = Some((7, 7, 0)))).is_err());
        let off = Configuration {
            disabled: vec!["A".into()],
            ..Configuration::default()
        };
        assert!(arrangement_for(&heads, &off).is_err());
        // One that is off stays off, and says so.
        let mut dark = head("B", "b");
        dark.enabled = false;
        let heads = [head("A", "a"), dark];
        let mut config = with(|_| {});
        assert!(arrangement_for(&heads, &config).is_err());
        config.disabled.push("B".into());
        assert_eq!(arrangement_for(&heads, &config).unwrap().monitor.len(), 1);
    }
}
