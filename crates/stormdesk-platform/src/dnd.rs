//! Drag-and-drop between windows and applications (#73), over wl_data_device.
//!
//! A Slint `DragArea` with text or files starts a native drag: this client offers the data in
//! text and `text/uri-list` types and draws the drag image as the drag icon. The compositor then
//! carries the drag to whichever window is under the pointer, this client's or another's.
//! A drag that comes in is read when it enters a window. Its moves and its drop go to Slint, whose
//! `DropArea`s choose the action. A drag of our own is read from what we offered, not
//! through a pipe to ourselves.

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use i_slint_core::data_transfer::DataTransfer;
use i_slint_core::input::BackendDragEvent;
use i_slint_core::items::{AllowedDragActions, DragAction, DropEvent};
use i_slint_core::window::{DragRequest, WindowInner};
use slint::LogicalPosition;
use smithay_client_toolkit::data_device_manager::WritePipe;
use smithay_client_toolkit::data_device_manager::data_device::{DataDeviceData, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{DataSourceHandler, DragSource};
use tracing::debug;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::clipboard::{PASTE_LIMIT, TEXT_TYPES, read_limited, send};
use crate::cursor::Picture;
use crate::window::WlWindow;
use crate::{App, Shared};

/// The type file lists travel in.
const URI_LIST: &str = "text/uri-list";

/// Drags in flight.
#[derive(Debug, Default)]
pub(crate) struct Drags {
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
}

/// A drag this client started.
#[derive(Debug)]
struct Outgoing {
    source: DragSource,
    text: Option<String>,
    uris: Option<String>,
    window: Weak<WlWindow>,
    /// The action the target chose, as the compositor last said.
    action: DndAction,
    icon: Option<WlSurface>,
}

/// A drag over one of this client's windows.
#[derive(Debug)]
struct Incoming {
    window: Weak<WlWindow>,
    data: DataTransfer,
    allowed: AllowedDragActions,
    /// The type the target takes the data in, while a drop target accepts it.
    accepted: Option<String>,
    types: Vec<String>,
}

/// Start a native drag for `request` from `window`, whose surface is `origin`. Returns `false`
/// when it cannot: Slint then drags within the window.
pub(crate) fn start(
    shared: &Shared,
    window: &WlWindow,
    origin: &WlSurface,
    request: &DragRequest,
) -> bool {
    let data = request.data();
    let text = data.plain_text().ok().map(|t| t.to_string());
    let uris = data
        .file_paths()
        .ok()
        .map(|paths| uri_list(paths.map(|p| p.to_path_buf())))
        .filter(|l| !l.is_empty());
    let mut types: Vec<&str> = Vec::new();
    if uris.is_some() {
        types.push(URI_LIST);
    }
    if text.is_some() {
        types.extend(TEXT_TYPES);
    }
    let allowed = request.allowed_actions();
    if types.is_empty() || !allowed.any() {
        return false;
    }
    let clipboard = shared.clipboard.borrow();
    let Some((manager, device)) = clipboard.data_device() else {
        return false;
    };
    debug!(?types, ?allowed, "starting a drag");
    let source = manager.create_drag_and_drop_source(&shared.qh, types, dnd_actions(allowed));
    let icon = Picture::from_image(request.drag_image()).and_then(|picture| {
        let surface = shared.compositor.create_surface(&shared.qh);
        let mut pool = shared.pictures.borrow_mut();
        let pool = pool.as_mut()?;
        picture.paint(&surface, pool).then_some(surface)
    });
    source.start_drag(device, origin, icon.as_ref(), clipboard.serial());
    drop(clipboard);
    let window = shared
        .window_by_id(window.id())
        .map(|w| Rc::downgrade(&w))
        .unwrap_or_default();
    let old = shared.drags.borrow_mut().outgoing.take();
    if let Some(old) = old {
        finish(old, DragAction::None);
    }
    shared.drags.borrow_mut().outgoing = Some(Outgoing {
        source,
        text,
        uris,
        window,
        action: DndAction::empty(),
        icon,
    });
    true
}

/// Tell Slint how a drag of ours ended, and let go of it.
fn finish(drag: Outgoing, action: DragAction) {
    if let Some(window) = drag.window.upgrade() {
        WindowInner::from_pub(window.window()).report_drag_finished(action);
    }
    if let Some(icon) = drag.icon {
        icon.destroy();
    }
}

/// The wl_data_device actions for Slint's allowed set.
fn dnd_actions(allowed: AllowedDragActions) -> DndAction {
    let mut a = DndAction::empty();
    if allowed.copy {
        a |= DndAction::Copy;
    }
    if allowed.move_ {
        a |= DndAction::Move;
    }
    if allowed.link {
        a |= DndAction::Ask;
    }
    a
}

/// Slint's allowed set for wl_data_device actions (`ask` stands for link).
fn allowed_actions(a: DndAction) -> AllowedDragActions {
    AllowedDragActions {
        copy: a.contains(DndAction::Copy),
        move_: a.contains(DndAction::Move),
        link: a.contains(DndAction::Ask),
    }
}

fn dnd_action(a: DragAction) -> DndAction {
    match a {
        DragAction::Copy => DndAction::Copy,
        DragAction::Move => DndAction::Move,
        DragAction::Link => DndAction::Ask,
        _ => DndAction::empty(),
    }
}

fn drag_action(a: DndAction) -> DragAction {
    if a.contains(DndAction::Move) {
        DragAction::Move
    } else if a.contains(DndAction::Copy) {
        DragAction::Copy
    } else if a.contains(DndAction::Ask) {
        DragAction::Link
    } else {
        DragAction::None
    }
}

/// The first allowed of move, copy and link: what is proposed with no modifier held.
fn proposed(allowed: AllowedDragActions) -> DragAction {
    if allowed.move_ {
        DragAction::Move
    } else if allowed.copy {
        DragAction::Copy
    } else if allowed.link {
        DragAction::Link
    } else {
        DragAction::None
    }
}

/// A `text/uri-list` of local files.
fn uri_list(paths: impl Iterator<Item = PathBuf>) -> String {
    let mut out = String::new();
    for path in paths {
        if !path.is_absolute() {
            continue;
        }
        out.push_str("file://");
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out.push_str("\r\n");
    }
    out
}

/// The local files in a `text/uri-list`; other URIs and comments are left out.
fn uri_paths(list: &str) -> Vec<PathBuf> {
    list.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|uri| {
            let rest = uri.strip_prefix("file://")?;
            // The host part: empty or this machine's name; the path starts at the next slash.
            let path = &rest[rest.find('/')?..];
            let mut bytes = Vec::with_capacity(path.len());
            let mut it = path.bytes();
            while let Some(b) = it.next() {
                if b == b'%' {
                    let hex = [it.next()?, it.next()?];
                    let hex = std::str::from_utf8(&hex).ok()?;
                    bytes.push(u8::from_str_radix(hex, 16).ok()?);
                } else {
                    bytes.push(b);
                }
            }
            Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes)))
        })
        .collect()
}

impl App {
    /// The drag offer on `device`, if one is over this client.
    fn drag_offer(device: &WlDataDevice) -> Option<DragOffer> {
        device.data::<DataDeviceData>()?.drag_offer()
    }

    /// What a drag that entered `window` carries: ours as we offered it, another client's read
    /// from it now.
    fn read_drag(&self, offer: &DragOffer) -> (DataTransfer, Vec<String>) {
        let mut data = DataTransfer::default();
        let types: Vec<String> = offer.with_mime_types(<[String]>::to_vec);
        let (text, uris) = match self.shared.drags.borrow().outgoing.as_ref() {
            Some(ours) => (ours.text.clone(), ours.uris.clone()),
            None => {
                let read = |mime: &str| -> Option<String> {
                    let pipe = offer.receive(mime.to_owned()).ok()?;
                    self.shared.conn.flush().ok()?;
                    read_limited(pipe.into(), PASTE_LIMIT)
                };
                let text = TEXT_TYPES
                    .iter()
                    .find(|t| types.iter().any(|o| o == *t))
                    .and_then(|t| read(t));
                let uris = types
                    .iter()
                    .any(|o| o == URI_LIST)
                    .then(|| read(URI_LIST))
                    .flatten();
                (text, uris)
            }
        };
        if let Some(text) = text {
            data.set_plain_text(text.into());
        }
        if let Some(uris) = uris {
            let paths = uri_paths(&uris);
            if !paths.is_empty() {
                data.set_file_paths(paths);
            }
        }
        (data, types)
    }

    /// Show Slint the drag at `at` and tell the source whether it may drop here.
    fn drag_moved(
        &mut self,
        offer: &DragOffer,
        at: (f64, f64),
        dropped: bool,
    ) -> Option<DragAction> {
        let mut drags = self.shared.drags.borrow_mut();
        let incoming = drags.incoming.as_mut()?;
        let window = incoming.window.upgrade()?;
        let mut event = DropEvent::default();
        event.data = incoming.data.clone();
        event.position = LogicalPosition::new(at.0 as f32, at.1 as f32);
        event.proposed_action = proposed(incoming.allowed);
        let allowed = incoming.allowed;
        let types = incoming.types.clone();
        drop(drags);
        let inner = WindowInner::from_pub(window.window());
        let action = if dropped {
            inner.process_drag_event(BackendDragEvent::Drop { event, allowed })
        } else {
            inner.process_drag_event(BackendDragEvent::Move { event, allowed })
        };
        let action = action.filter(|a| *a != DragAction::None);
        debug!(dropped, ?at, ?action, ?allowed, "drag over a window");
        if !dropped {
            let mime = action.and_then(|_| {
                [URI_LIST]
                    .iter()
                    .chain(TEXT_TYPES.iter())
                    .find(|t| types.iter().any(|o| o == *t))
                    .map(|t| (*t).to_owned())
            });
            offer.accept_mime_type(offer.serial, mime.clone());
            let a = action.map_or(DndAction::empty(), dnd_action);
            offer.set_actions(a, a);
            if let Some(incoming) = self.shared.drags.borrow_mut().incoming.as_mut() {
                incoming.accepted = mime;
            }
        }
        action
    }
}

impl DataDeviceHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        x: f64,
        y: f64,
        surface: &WlSurface,
    ) {
        let Some(offer) = Self::drag_offer(device) else {
            debug!("a drag entered with no offer");
            return;
        };
        let Some(window) = self.shared.window_for(surface) else {
            debug!("a drag entered a surface that is no window");
            return;
        };
        debug!(actions = ?offer.source_actions, "a drag entered");
        let (data, types) = self.read_drag(&offer);
        self.shared.drags.borrow_mut().incoming = Some(Incoming {
            window: Rc::downgrade(&window),
            data,
            allowed: allowed_actions(offer.source_actions),
            accepted: None,
            types,
        });
        self.drag_moved(&offer, (x, y), false);
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(incoming) = self.shared.drags.borrow_mut().incoming.take()
            && let Some(window) = incoming.window.upgrade()
        {
            WindowInner::from_pub(window.window()).process_drag_event(BackendDragEvent::Leave);
        }
    }

    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        x: f64,
        y: f64,
    ) {
        if let Some(offer) = Self::drag_offer(device) {
            self.drag_moved(&offer, (x, y), false);
        }
    }

    // The clipboard's offers are kept by the toolkit; a paste reads them when Slint asks.
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, device: &WlDataDevice) {
        let Some(offer) = Self::drag_offer(device) else {
            return;
        };
        let accepted = self
            .shared
            .drags
            .borrow()
            .incoming
            .as_ref()
            .and_then(|i| i.accepted.clone());
        let action = self.drag_moved(&offer, (offer.x, offer.y), true);
        debug!(?action, ?accepted, selected = ?offer.selected_action, "a drag dropped");
        // Finishing is only allowed once a type and an action were accepted.
        if action.is_some() && accepted.is_some() && !offer.selected_action.is_empty() {
            offer.finish();
        }
        offer.destroy();
        self.shared.drags.borrow_mut().incoming = None;
    }
}

impl DataOfferHandler for App {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        offer: &mut DragOffer,
        actions: DndAction,
    ) {
        if let Some(incoming) = self.shared.drags.borrow_mut().incoming.as_mut() {
            incoming.allowed = allowed_actions(actions);
        }
        let _ = offer;
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

impl DataSourceHandler for App {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        pipe: WritePipe,
    ) {
        let drags = self.shared.drags.borrow();
        match drags
            .outgoing
            .as_ref()
            .filter(|d| d.source.inner() == source)
        {
            Some(drag) => {
                let data = if mime == URI_LIST {
                    drag.uris.clone()
                } else {
                    drag.text.clone()
                };
                if let Some(data) = data {
                    send(pipe, data);
                }
            }
            None => self.shared.clipboard.borrow().source_asked(source, pipe),
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        let ours = self
            .shared
            .drags
            .borrow()
            .outgoing
            .as_ref()
            .is_some_and(|d| d.source.inner() == source);
        if ours {
            debug!("our drag was cancelled");
            if let Some(drag) = self.shared.drags.borrow_mut().outgoing.take() {
                finish(drag, DragAction::None);
            }
        } else {
            self.shared.clipboard.borrow_mut().source_cancelled(source);
        }
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        let drag = {
            let mut drags = self.shared.drags.borrow_mut();
            match drags.outgoing.as_ref() {
                Some(d) if d.source.inner() == source => drags.outgoing.take(),
                _ => None,
            }
        };
        if let Some(drag) = drag {
            let action = drag_action(drag.action);
            finish(drag, action);
        }
    }

    fn action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        action: DndAction,
    ) {
        if let Some(drag) = self.shared.drags.borrow_mut().outgoing.as_mut()
            && drag.source.inner() == source
        {
            drag.action = action;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn file_lists_round_trip_with_escapes() {
        let paths = vec![PathBuf::from("/tmp/a b/ü.txt"), PathBuf::from("/x")];
        let list = uri_list(paths.clone().into_iter());
        assert_eq!(list, "file:///tmp/a%20b/%C3%BC.txt\r\nfile:///x\r\n");
        assert_eq!(uri_paths(&list), paths);
    }

    #[test]
    fn other_uris_and_comments_are_left_out() {
        let list = "# a comment\r\nhttps://example.com/x\r\nfile://localhost/etc/hosts\r\n";
        assert_eq!(uri_paths(list), vec![PathBuf::from("/etc/hosts")]);
        assert_eq!(uri_list([PathBuf::from("relative")].into_iter()), "");
    }

    #[test]
    fn actions_map_both_ways() {
        let all = AllowedDragActions {
            copy: true,
            move_: true,
            link: true,
        };
        assert_eq!(allowed_actions(dnd_actions(all)), all);
        assert_eq!(
            proposed(all),
            DragAction::Move,
            "move first, as Slint proposes"
        );
        assert_eq!(drag_action(dnd_action(DragAction::Copy)), DragAction::Copy);
        assert_eq!(drag_action(DndAction::empty()), DragAction::None);
    }
}
