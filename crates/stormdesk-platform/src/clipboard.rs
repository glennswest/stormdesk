//! The clipboard and the primary selection (#69), over wl_data_device and
//! zwp_primary_selection_v1.
//!
//! Copying makes this client the selection's source: it offers the text in the usual text types
//! and writes it to whoever pastes. Pasting asks the current offer for text and reads it, with a
//! time limit so a source that never answers cannot hang the app. The compositor only lets the
//! client with keyboard focus set a selection, so a copy uses the serial of the latest input.

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::mpsc;
use std::time::Duration;

use slint::platform::Clipboard;
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{
    CopyPasteSource, DataSourceHandler,
};
use smithay_client_toolkit::data_device_manager::{DataDeviceManagerState, WritePipe};
use smithay_client_toolkit::primary_selection::PrimarySelectionManagerState;
use smithay_client_toolkit::primary_selection::device::{
    PrimarySelectionDevice, PrimarySelectionDeviceHandler,
};
use smithay_client_toolkit::primary_selection::selection::{
    PrimarySelectionSource, PrimarySelectionSourceHandler,
};
use smithay_client_toolkit::reexports::protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
};
use tracing::warn;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, QueueHandle};

use crate::App;

/// Text types, most preferred first: what a copy offers and what a paste asks for.
pub(crate) const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// How long a paste waits for the source to send its text.
const PASTE_LIMIT: Duration = Duration::from_secs(1);

/// The seat's clipboards: the devices, and what this client has copied.
#[derive(Debug, Default)]
pub(crate) struct Clipboards {
    data: Option<DataDeviceManagerState>,
    primary: Option<PrimarySelectionManagerState>,
    device: Option<DataDevice>,
    primary_device: Option<PrimarySelectionDevice>,
    /// The clipboard while this client owns it.
    copied: Option<(CopyPasteSource, String)>,
    /// The primary selection while this client owns it.
    selected: Option<(PrimarySelectionSource, String)>,
    /// The serial of the latest input event, which a copy needs.
    serial: u32,
}

impl Clipboards {
    /// Bind the managers the compositor offers.
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self {
            data: DataDeviceManagerState::bind(globals, qh).ok(),
            primary: PrimarySelectionManagerState::bind(globals, qh).ok(),
            ..Self::default()
        }
    }

    /// Make the devices for `seat`, once.
    pub(crate) fn add_seat(&mut self, qh: &QueueHandle<App>, seat: &WlSeat) {
        if self.device.is_none() {
            self.device = self.data.as_ref().map(|m| m.get_data_device(qh, seat));
        }
        if self.primary_device.is_none() {
            self.primary_device = self
                .primary
                .as_ref()
                .map(|m| m.get_selection_device(qh, seat));
        }
    }

    /// Note an input event's serial.
    pub(crate) fn input(&mut self, serial: u32) {
        self.serial = serial;
    }

    /// Copy `text` to `clipboard`. Nothing happens when the compositor offers no such clipboard.
    pub(crate) fn set(&mut self, qh: &QueueHandle<App>, text: &str, clipboard: &Clipboard) {
        match clipboard {
            Clipboard::DefaultClipboard => {
                let (Some(manager), Some(device)) = (&self.data, &self.device) else {
                    return;
                };
                let source = manager.create_copy_paste_source(qh, TEXT_TYPES);
                source.set_selection(device, self.serial);
                if let Some((old, _)) = self.copied.replace((source, text.to_owned())) {
                    old.inner().destroy();
                }
            }
            Clipboard::SelectionClipboard => {
                let (Some(manager), Some(device)) = (&self.primary, &self.primary_device) else {
                    return;
                };
                let source = manager.create_selection_source(qh, TEXT_TYPES);
                source.set_selection(device, self.serial);
                if let Some((old, _)) = self.selected.replace((source, text.to_owned())) {
                    old.inner().destroy();
                }
            }
            _ => {}
        }
    }

    /// The text on `clipboard`: this client's own copy, or what the current source sends.
    pub(crate) fn text(&self, conn: &Connection, clipboard: &Clipboard) -> Option<String> {
        let pipe = match clipboard {
            Clipboard::DefaultClipboard => {
                if let Some((_, text)) = &self.copied {
                    return Some(text.clone());
                }
                let offer = self.device.as_ref()?.data().selection_offer()?;
                let mime = offer.with_mime_types(best_type)?;
                offer.receive(mime).ok()?
            }
            Clipboard::SelectionClipboard => {
                if let Some((_, text)) = &self.selected {
                    return Some(text.clone());
                }
                let offer = self.primary_device.as_ref()?.data().selection_offer()?;
                let mime = offer.with_mime_types(best_type)?;
                offer.receive(mime).ok()?
            }
            _ => return None,
        };
        if let Err(e) = conn.flush() {
            warn!(%e, "paste");
            return None;
        }
        read_limited(pipe.into(), PASTE_LIMIT)
    }

    /// The text for a source this client set, if it is still the current one.
    fn copied_text(&self, source: &WlDataSource) -> Option<String> {
        self.copied
            .as_ref()
            .filter(|(s, _)| s.inner() == source)
            .map(|(_, t)| t.clone())
    }

    fn selected_text(&self, source: &ZwpPrimarySelectionSourceV1) -> Option<String> {
        self.selected
            .as_ref()
            .filter(|(s, _)| s.inner() == source)
            .map(|(_, t)| t.clone())
    }
}

/// The most preferred text type among `offered`.
fn best_type(offered: &[String]) -> Option<String> {
    TEXT_TYPES
        .iter()
        .find(|t| offered.iter().any(|o| o == *t))
        .map(|t| (*t).to_owned())
}

/// Read `fd` to its end on a helper thread, giving up after `limit`.
pub(crate) fn read_limited(fd: OwnedFd, limit: Duration) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::fs::File::from(fd).read_to_end(&mut bytes);
        let _ = tx.send(read.map(|_| bytes));
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(bytes)) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Ok(Err(e)) => {
            warn!(%e, "paste");
            None
        }
        Err(_) => {
            warn!("paste: the source sent nothing in time");
            None
        }
    }
}

/// Write `text` to `pipe` on a helper thread, so a slow reader cannot hold up the event loop.
fn send(pipe: WritePipe, text: String) {
    let fd: OwnedFd = pipe.into();
    std::thread::spawn(move || {
        if let Err(e) = std::fs::File::from(fd).write_all(text.as_bytes()) {
            warn!(%e, "copy: writing to the reader");
        }
    });
}

impl DataDeviceHandler for App {
    // Drag-and-drop is not offered (#73): drags from other clients are ignored.
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataDevice,
        _: f64,
        _: f64,
        _: &WlSurface,
    ) {
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}
    // The toolkit keeps the current offer; a paste reads it when Slint asks.
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
}

impl DataOfferHandler for App {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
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
        _mime: String,
        pipe: WritePipe,
    ) {
        if let Some(text) = self.shared.clipboard.borrow().copied_text(source) {
            send(pipe, text);
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        let mut clipboard = self.shared.clipboard.borrow_mut();
        if clipboard
            .copied
            .as_ref()
            .is_some_and(|(s, _)| s.inner() == source)
        {
            clipboard.copied = None;
        }
        source.destroy();
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl PrimarySelectionDeviceHandler for App {
    // As for the clipboard: the toolkit keeps the offer.
    fn selection(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ZwpPrimarySelectionDeviceV1,
    ) {
    }
}

impl PrimarySelectionSourceHandler for App {
    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &ZwpPrimarySelectionSourceV1,
        _mime: String,
        pipe: WritePipe,
    ) {
        if let Some(text) = self.shared.clipboard.borrow().selected_text(source) {
            send(pipe, text);
        }
    }

    fn cancelled(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &ZwpPrimarySelectionSourceV1,
    ) {
        let mut clipboard = self.shared.clipboard.borrow_mut();
        if clipboard
            .selected
            .as_ref()
            .is_some_and(|(s, _)| s.inner() == source)
        {
            clipboard.selected = None;
        }
        source.destroy();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn utf8_text_is_preferred() {
        let offered = ["STRING".to_owned(), "text/plain;charset=utf-8".to_owned()];
        assert_eq!(
            best_type(&offered).as_deref(),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(
            best_type(&["image/png".to_owned()]),
            None,
            "no text, no paste"
        );
    }

    #[test]
    fn a_paste_reads_to_the_end_and_gives_up_on_a_silent_source() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all("héllo".as_bytes()).unwrap();
        drop(writer);
        assert_eq!(
            read_limited(reader.into(), PASTE_LIMIT).as_deref(),
            Some("héllo")
        );

        let (reader, writer) = std::io::pipe().unwrap();
        assert_eq!(
            read_limited(reader.into(), Duration::from_millis(50)),
            None,
            "a source that never closes is given up on"
        );
        drop(writer);
    }
}
