//! Input methods (#70), over zwp_text_input_v3.
//!
//! A Slint text field with focus asks for the input method (`input_method_request`). The window
//! keeps what it asked for. While the compositor says the seat's text input is on that window
//! (`enter`), the platform enables text input with the field's surrounding text, cursor rectangle
//! and content type, and keeps them current. What the input method sends (text being composed,
//! committed text and deletions around the cursor) arrives in batches ending with `done`. Each
//! batch becomes one Slint composition event.

use std::rc::Rc;

use i_slint_core::input::{InternalKeyEvent, KeyEventType};
use i_slint_core::items::{InputType, KeyEvent};
use i_slint_core::window::InputMethodProperties;
use slint::platform::WindowEvent;
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::App;
use crate::window::WlWindow;

/// The most surrounding text the protocol carries, in bytes.
const SURROUNDING_MAX: usize = 4000;

/// The seat's text input, and what the input method has sent since the last `done`.
#[derive(Debug, Default)]
pub(crate) struct TextInput {
    manager: Option<ZwpTextInputManagerV3>,
    input: Option<ZwpTextInputV3>,
    /// The surface the compositor has put text input on.
    focus: Option<WlSurface>,
    /// Whether text input is enabled for that surface.
    enabled: bool,
    pending: Batch,
    /// Whether the focused field shows text being composed.
    composing: bool,
}

/// One batch of input method events.
#[derive(Debug, Default, PartialEq)]
struct Batch {
    preedit: Option<(String, i32, i32)>,
    commit: Option<String>,
    delete: Option<(u32, u32)>,
}

impl TextInput {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self {
            manager: globals.bind(qh, 1..=1, ()).ok(),
            ..Self::default()
        }
    }

    /// Make the text input for `seat`, once.
    pub(crate) fn add_seat(&mut self, qh: &QueueHandle<App>, seat: &WlSeat) {
        if self.input.is_none() {
            self.input = self
                .manager
                .as_ref()
                .map(|m| m.get_text_input(seat, qh, ()));
        }
    }

    /// A window's field asks for the input method with `props`, or (`None`) no longer does.
    /// Sent to the compositor if text input is on `surface`.
    pub(crate) fn request(&mut self, surface: &WlSurface, props: Option<&InputMethodProperties>) {
        let Some(input) = &self.input else {
            return;
        };
        if self.focus.as_ref() != Some(surface) {
            return;
        }
        match props {
            Some(p) => {
                if !self.enabled {
                    input.enable();
                    self.enabled = true;
                }
                send_state(input, p);
            }
            None if self.enabled => {
                input.disable();
                self.enabled = false;
            }
            None => return,
        }
        input.commit();
    }
}

/// The field's state, as text-input requests (without the commit).
fn send_state(input: &ZwpTextInputV3, p: &InputMethodProperties) {
    let (text, cursor, anchor) = surrounding(
        p.text.as_str(),
        p.cursor_position,
        p.anchor_position.unwrap_or(p.cursor_position),
    );
    input.set_surrounding_text(text, cursor, anchor);
    let (hint, purpose) = content_type(&p.input_type, p.single_line);
    input.set_content_type(hint, purpose);
    // Surface-local coordinates are logical pixels, as Slint's are.
    input.set_cursor_rectangle(
        p.cursor_rect_origin.x as i32,
        p.cursor_rect_origin.y as i32,
        p.cursor_rect_size.width.ceil() as i32,
        p.cursor_rect_size.height.ceil() as i32,
    );
}

/// At most [`SURROUNDING_MAX`] bytes of `text` around the cursor and anchor (byte offsets), cut
/// on character boundaries, with the offsets moved to match.
fn surrounding(text: &str, cursor: usize, anchor: usize) -> (String, i32, i32) {
    let cursor = cursor.min(text.len());
    let anchor = anchor.min(text.len());
    if text.len() <= SURROUNDING_MAX {
        return (text.to_owned(), offset(cursor), offset(anchor));
    }
    let (lo, hi) = (cursor.min(anchor), cursor.max(anchor));
    // Keep the selection whole if it fits, centred in what is sent.
    let spare = SURROUNDING_MAX.saturating_sub(hi - lo);
    let mut start = lo.saturating_sub(spare / 2);
    let mut end = (start + SURROUNDING_MAX).min(text.len());
    start = end.saturating_sub(SURROUNDING_MAX);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let within = |o: usize| offset(o.clamp(start, end) - start);
    (text[start..end].to_owned(), within(cursor), within(anchor))
}

fn offset(o: usize) -> i32 {
    i32::try_from(o).unwrap_or(i32::MAX)
}

fn content_type(input: &InputType, single_line: bool) -> (ContentHint, ContentPurpose) {
    let multiline = if single_line {
        ContentHint::None
    } else {
        ContentHint::Multiline
    };
    match input {
        InputType::Password => (
            ContentHint::HiddenText | ContentHint::SensitiveData,
            ContentPurpose::Password,
        ),
        InputType::Number => (ContentHint::None, ContentPurpose::Digits),
        InputType::Decimal => (ContentHint::None, ContentPurpose::Number),
        _ => (
            ContentHint::Completion | ContentHint::Spellcheck | multiline,
            ContentPurpose::Normal,
        ),
    }
}

/// The Slint event for a batch, given whether the field shows text being composed.
fn composition(batch: Batch, composing: bool) -> Option<InternalKeyEvent> {
    if batch == Batch::default() && !composing {
        return None;
    }
    let mut event = InternalKeyEvent {
        event_type: if batch.commit.is_some() || batch.delete.is_some() {
            KeyEventType::CommitComposition
        } else {
            KeyEventType::UpdateComposition
        },
        ..InternalKeyEvent::default()
    };
    let mut key = KeyEvent::default();
    key.text = batch.commit.unwrap_or_default().into();
    event.key_event = key;
    if let Some((before, after)) = batch.delete {
        event.replacement_range = Some(-offset(before as usize)..offset(after as usize));
    }
    // No preedit in a batch means no text is being composed any more.
    if let Some((text, begin, end)) = batch.preedit {
        event.preedit_selection = (begin >= 0 && end >= 0).then_some(begin..end);
        event.preedit_text = text.into();
    }
    Some(event)
}

impl App {
    fn text_input_window(&self) -> Option<Rc<WlWindow>> {
        let ti = self.shared.text_input.borrow();
        ti.focus.as_ref().and_then(|s| self.shared.window_for(s))
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for App {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: <ZwpTextInputManagerV3 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTextInputV3, ()> for App {
    fn event(
        app: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                {
                    let mut ti = app.shared.text_input.borrow_mut();
                    ti.focus = Some(surface.clone());
                    ti.enabled = false;
                    ti.pending = Batch::default();
                }
                // Text input is here now: send what the window's field asked for.
                if let Some(w) = app.shared.window_for(&surface) {
                    w.resend_input_method();
                }
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                let window = app.text_input_window();
                let was_composing = {
                    let mut ti = app.shared.text_input.borrow_mut();
                    if ti.enabled
                        && let Some(input) = &ti.input
                    {
                        input.disable();
                        input.commit();
                    }
                    ti.focus = None;
                    ti.enabled = false;
                    ti.pending = Batch::default();
                    std::mem::take(&mut ti.composing)
                };
                // Text left uncommitted is dropped with the focus.
                if let (Some(w), Some(e)) = (window, composition(Batch::default(), was_composing)) {
                    w.dispatch(WindowEvent::internal(e));
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                app.shared.text_input.borrow_mut().pending.preedit =
                    Some((text.unwrap_or_default(), cursor_begin, cursor_end));
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                app.shared.text_input.borrow_mut().pending.commit = Some(text.unwrap_or_default());
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                app.shared.text_input.borrow_mut().pending.delete =
                    Some((before_length, after_length));
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let window = app.text_input_window();
                let event = {
                    let mut ti = app.shared.text_input.borrow_mut();
                    let batch = std::mem::take(&mut ti.pending);
                    let composing = ti.composing;
                    ti.composing = batch
                        .preedit
                        .as_ref()
                        .is_some_and(|(t, _, _)| !t.is_empty());
                    composition(batch, composing)
                };
                if let (Some(w), Some(e)) = (window, event) {
                    w.dispatch(WindowEvent::internal(e));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn short_text_is_sent_whole() {
        assert_eq!(surrounding("héllo", 3, 1), ("héllo".to_owned(), 3, 1));
    }

    #[test]
    fn long_text_is_cut_around_the_cursor_on_character_boundaries() {
        let text = "é".repeat(3000); // 6000 bytes
        let (sent, cursor, anchor) = surrounding(&text, 3000, 3000);
        assert!(sent.len() <= SURROUNDING_MAX, "{}", sent.len());
        assert!(sent.chars().all(|c| c == 'é'), "whole characters only");
        assert_eq!(cursor, anchor);
        assert!(
            sent.is_char_boundary(cursor as usize),
            "the cursor is on a boundary"
        );
        assert!(
            cursor > 0 && (cursor as usize) < sent.len(),
            "the cursor is inside: {cursor}"
        );
    }

    #[test]
    fn a_batch_becomes_one_composition_event() {
        let e = composition(
            Batch {
                preedit: Some(("ka".into(), 2, 2)),
                ..Batch::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(e.event_type, KeyEventType::UpdateComposition);
        assert_eq!(e.preedit_text.as_str(), "ka");
        assert_eq!(e.preedit_selection, Some(2..2));

        let e = composition(
            Batch {
                commit: Some("か".into()),
                delete: Some((1, 0)),
                ..Batch::default()
            },
            true,
        )
        .unwrap();
        assert_eq!(e.event_type, KeyEventType::CommitComposition);
        assert_eq!(e.key_event.text.as_str(), "か");
        assert_eq!(e.replacement_range, Some(-1..0));
        assert_eq!(e.preedit_text.as_str(), "", "composing ends");

        assert!(
            composition(Batch::default(), false).is_none(),
            "an empty batch with nothing composed changes nothing"
        );
        let e = composition(Batch::default(), true).unwrap();
        assert_eq!(e.preedit_text.as_str(), "", "an empty batch ends composing");
    }

    #[test]
    fn passwords_are_hidden_from_the_input_method() {
        let (hint, purpose) = content_type(&InputType::Password, true);
        assert!(hint.contains(ContentHint::SensitiveData | ContentHint::HiddenText));
        assert_eq!(purpose, ContentPurpose::Password);
        let (hint, _) = content_type(&InputType::Text, false);
        assert!(hint.contains(ContentHint::Multiline));
    }
}
