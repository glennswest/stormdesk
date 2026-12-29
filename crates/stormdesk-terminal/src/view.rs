//! The terminal's window: the emulator's screen as rows of like-looking text, keys and pointer to
//! the program, scrolling back, and copying.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::platform::Key as SlintKey;
use slint::{
    Color, ComponentHandle as _, Model as _, ModelRc, PlatformError, SharedString, VecModel,
};
use stormdesk_model::terminal::{
    Colour, Key, Line, Mods, Point, Style, Terminal, encode_key, encode_text,
};
use stormdesk_platform::settings::{COLOR_SCHEME, Values};
use stormdesk_proto::settings::{
    FONT, HIGH_CONTRAST, TERMINAL_FONT, TERMINAL_TEXT_SIZE, TEXT_SIZE, text_size,
};
use tracing::warn;

use crate::pty::{Program, Pty};
use crate::ui::{Licence, Product, Run, TerminalWindow, Tokens};

const FOREGROUND: Color = Color::from_rgb_u8(0xd8, 0xdc, 0xe2);
const BACKGROUND: Color = Color::from_rgb_u8(0x16, 0x1a, 0x20);
const SELECTION: Color = Color::from_rgb_u8(0x35, 0x4a, 0x66);

/// The 16 named colours: black, red, green, yellow, blue, magenta, cyan, white, and the bright
/// ones. Each is readable on the background, but black, which is for backgrounds.
const NAMED: [(u8, u8, u8); 16] = [
    (0x2a, 0x30, 0x3a),
    (0xe0, 0x6c, 0x6c),
    (0x7d, 0xb8, 0x7a),
    (0xd6, 0xb0, 0x5c),
    (0x6e, 0x9f, 0xe0),
    (0xbd, 0x8a, 0xd6),
    (0x5f, 0xb8, 0xbd),
    (0xc8, 0xce, 0xd6),
    (0x7a, 0x86, 0x96),
    (0xf2, 0x8b, 0x8b),
    (0x9a, 0xd6, 0x96),
    (0xf0, 0xcd, 0x7c),
    (0x93, 0xbd, 0xf5),
    (0xd6, 0xa8, 0xec),
    (0x82, 0xd6, 0xdb),
    (0xf2, 0xf5, 0xf8),
];

/// The families to look for a monospace one in, the likeliest first: the system's own choice, those
/// that are called so, the rest. A system without a font configuration has no choice of its own, and
/// names all its families in its place.
fn families() -> Vec<String> {
    let mut fonts = fontique::Collection::new(fontique::CollectionOptions::default());
    let ids: Vec<_> = fonts
        .generic_families(fontique::GenericFamily::Monospace)
        .collect();
    let mut all: Vec<String> = ids
        .into_iter()
        .take(1)
        .filter_map(|id| fonts.family_name(id).map(str::to_owned))
        .collect();
    let mut others: Vec<String> = fonts.family_names().map(str::to_owned).collect();
    others.sort_by_key(|name| (!name.to_lowercase().contains("mono"), name.clone()));
    all.extend(others);
    all
}

/// TERM-011: have `window` draw in the family `chosen`, if it is there and its characters are all as wide,
/// else in the usual one. Whether they are.
fn use_font(window: &TerminalWindow, chosen: &str) -> bool {
    if !chosen.is_empty() {
        window.set_mono_family(chosen.into());
        if window.get_even() {
            return true;
        }
        warn!(chosen, "not a monospace font that is installed");
    }
    choose_font(window)
}

/// TERM-011: have `window` draw in the first family whose characters are all as wide (Slint takes fonts by
/// family name only). Whether there is one.
fn choose_font(window: &TerminalWindow) -> bool {
    let families = families();
    for name in &families {
        window.set_mono_family(name.into());
        if window.get_even() {
            return true;
        }
    }
    warn!("no monospace font: each character is drawn in a cell of its own");
    let first = families.first().map_or("monospace", String::as_str);
    window.set_mono_family(first.into());
    false
}

fn colour(c: Colour, default: Color) -> Color {
    let (r, g, b) = match c {
        Colour::Default => return default,
        Colour::Rgb(r, g, b) => (r, g, b),
        Colour::Indexed(i) => {
            Colour::cube(i).unwrap_or_else(|| NAMED[usize::from(i) % NAMED.len()])
        }
    };
    Color::from_rgb_u8(r, g, b)
}

/// Foreground and background of a cell, as they are drawn.
fn colours(s: Style, inverted: bool, selected: bool) -> (Color, Color) {
    // Bold brightens the eight dark named colours, as programs expect.
    let fg = match s.fg {
        Colour::Indexed(i @ 0..=7) if s.bold => Colour::Indexed(i + 8),
        c => c,
    };
    let (mut fg, mut bg) = (colour(fg, FOREGROUND), colour(s.bg, BACKGROUND));
    if s.dim {
        fg = fg.mix(&bg, 0.6);
    }
    if s.inverse != inverted {
        std::mem::swap(&mut fg, &mut bg);
    }
    if selected {
        bg = SELECTION;
    }
    (fg, bg)
}

/// A row as runs of cells that look the same. ASCII runs together where the font is `even`; any
/// other character is a run of its own, as it may come from another font with other widths.
fn runs(
    line: &Line,
    even: bool,
    cursor: Option<usize>,
    selected: impl Fn(usize) -> bool,
) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut joins = false;
    for (col, cell) in line.cells.iter().enumerate() {
        if cell.text.is_empty() {
            continue;
        }
        let (fg, bg) = colours(cell.style, cursor == Some(col), selected(col));
        let simple = even && cell.text.is_ascii();
        let run = Run {
            text: SharedString::from(cell.text.as_str()),
            col: int(col),
            cells: if cell.wide { 2 } else { 1 },
            fg,
            bg,
            filled: bg != BACKGROUND,
            bold: cell.style.bold,
            italic: cell.style.italic,
            underline: cell.style.underline,
            strike: cell.style.strike,
        };
        match out.last_mut() {
            Some(last) if joins && simple && alike(last, &run) => {
                last.text.push_str(&run.text);
                last.cells += 1;
            }
            _ => out.push(run),
        }
        joins = simple;
    }
    // Nothing to draw for blanks at the end.
    while out
        .last()
        .is_some_and(|r| !r.filled && !r.underline && !r.strike && r.text.trim().is_empty())
    {
        out.pop();
    }
    if let Some(last) = out.last_mut()
        && !last.filled
        && !last.underline
        && !last.strike
    {
        // Only runs of ASCII have blanks at the end after something else, one cell each.
        let text = last.text.trim_end_matches(' ');
        let blanks = last.text.len() - text.len();
        if blanks > 0 {
            last.text = SharedString::from(text);
            last.cells -= int(blanks);
        }
    }
    out
}

fn alike(a: &Run, b: &Run) -> bool {
    (a.fg, a.bg, a.bold, a.italic, a.underline, a.strike)
        == (b.fg, b.bg, b.bold, b.italic, b.underline, b.strike)
}

fn int(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// The key of a Slint key event that is not text.
fn special(text: &str) -> Option<Key> {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let is = |k: SlintKey| c == char::from(k);
    let keys = [
        (SlintKey::UpArrow, Key::Up),
        (SlintKey::DownArrow, Key::Down),
        (SlintKey::LeftArrow, Key::Left),
        (SlintKey::RightArrow, Key::Right),
        (SlintKey::Home, Key::Home),
        (SlintKey::End, Key::End),
        (SlintKey::PageUp, Key::PageUp),
        (SlintKey::PageDown, Key::PageDown),
        (SlintKey::Insert, Key::Insert),
        (SlintKey::Delete, Key::Delete),
        (SlintKey::Backspace, Key::Backspace),
        (SlintKey::Return, Key::Enter),
        (SlintKey::Tab, Key::Tab),
        (SlintKey::Backtab, Key::Tab),
        (SlintKey::Escape, Key::Escape),
        (SlintKey::F1, Key::Function(1)),
        (SlintKey::F2, Key::Function(2)),
        (SlintKey::F3, Key::Function(3)),
        (SlintKey::F4, Key::Function(4)),
        (SlintKey::F5, Key::Function(5)),
        (SlintKey::F6, Key::Function(6)),
        (SlintKey::F7, Key::Function(7)),
        (SlintKey::F8, Key::Function(8)),
        (SlintKey::F9, Key::Function(9)),
        (SlintKey::F10, Key::Function(10)),
        (SlintKey::F11, Key::Function(11)),
        (SlintKey::F12, Key::Function(12)),
    ];
    keys.into_iter().find(|(k, _)| is(*k)).map(|(_, k)| k)
}

/// Whether a key event is a modifier or another key that types nothing: Slint's own codes.
fn silent(text: &str) -> bool {
    text.is_empty()
        || text
            .chars()
            .all(|c| matches!(c, '\u{f700}'..='\u{f8ff}' | '\u{10}'..='\u{18}'))
}

struct Inner {
    window: slint::Weak<TerminalWindow>,
    term: Terminal,
    pty: Option<Pty>,
    /// Whether the font's characters are all as wide.
    even: bool,
    rows: Rc<VecModel<ModelRc<Run>>>,
    /// What each row shows, to change only the ones that differ.
    shown: Vec<Vec<Run>>,
    /// Lines scrolled back.
    back: usize,
    selection: Option<(Point, Point)>,
    /// Where a drag began; a selection once it reaches another cell.
    anchor: Option<Point>,
    name: String,
}

impl Inner {
    /// The first line shown.
    fn top(&self) -> usize {
        self.term.history() - self.back.min(self.term.history())
    }

    fn output(&mut self) {
        let Some(pty) = &self.pty else { return };
        let (bytes, ended) = pty.take_output();
        let before = self.term.history();
        self.term.feed(&bytes);
        pty.send(self.term.take_replies());
        // Somebody reading the scrollback keeps their place.
        if self.back > 0 {
            self.back += self.term.history().saturating_sub(before);
        }
        self.show();
        if ended {
            self.pty = None;
            // An error means the event loop has ended already.
            let _ = slint::quit_event_loop();
        }
    }

    fn show(&mut self) {
        let Some(w) = self.window.upgrade() else {
            return;
        };
        self.back = self.back.min(self.term.history());
        let (_, rows) = self.term.size();
        let (top, cursor) = (self.top(), self.term.cursor());
        let visible = self.term.modes().cursor_visible;
        let focused = w.get_has_focus();
        let range = self.selection.map(|(a, b)| (a.min(b), a.max(b)));
        self.shown.resize_with(rows, Vec::new);
        while self.rows.row_count() > rows {
            self.rows.remove(self.rows.row_count() - 1);
        }
        for row in 0..rows {
            let line = top + row;
            let at = (visible && focused && cursor.line == line).then_some(cursor.col);
            let selected = |col| range.is_some_and(|(a, b)| (a..=b).contains(&Point { line, col }));
            let new = self
                .term
                .line(line)
                .map(|l| runs(l, self.even, at, selected))
                .unwrap_or_default();
            let known = row < self.rows.row_count();
            if known && self.shown[row] == new {
                continue;
            }
            let model = ModelRc::new(VecModel::from(new.clone()));
            if known {
                self.rows.set_row_data(row, model);
            } else {
                self.rows.push(model);
            }
            self.shown[row] = new;
        }
        w.set_cursor_shown(visible && cursor.line < top + rows);
        w.set_cursor_row(int(cursor.line - top.min(cursor.line)));
        w.set_cursor_col(int(cursor.col));
        let title = self.term.title().unwrap_or(&self.name);
        if w.get_window_title() != title {
            w.set_window_title(title.into());
        }
    }

    fn resize(&mut self, width: f32, height: f32) {
        // Before the window has a size: what the shell says already must not wrap at two columns.
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let Some(w) = self.window.upgrade() else {
            return;
        };
        // What is short of a cell by less than can be seen is a rounded one.
        let fit = |space: f32, cell: f32| (space / cell + 0.01).floor().clamp(1.0, 1000.0) as usize;
        let size = (
            fit(width, w.get_cell_width()).max(2),
            fit(height, w.get_cell_height()),
        );
        if size == self.term.size() {
            return;
        }
        self.term.resize(size.0, size.1);
        self.selection = None;
        if let Some(Err(e)) = self.pty.as_ref().map(|p| p.resize(size.0, size.1)) {
            warn!(%e, "the terminal's new size");
        }
        self.show();
    }

    fn scroll(&mut self, up: f32) {
        // At least a line for any movement.
        let lines = up.abs().ceil() as usize;
        self.back = if up > 0.0 {
            (self.back + lines).min(self.term.history())
        } else {
            self.back.saturating_sub(lines)
        };
        self.show();
    }

    fn type_bytes(&mut self, bytes: Vec<u8>) {
        if let Some(pty) = &self.pty {
            pty.send(bytes);
        }
        if self.back > 0 || self.selection.is_some() {
            self.back = 0;
            self.selection = None;
            self.show();
        }
    }

    fn key(&mut self, text: &str, mods: Mods) -> bool {
        let special = special(text);
        if mods.shift && !mods.control && !mods.alt {
            let page = self.term.size().1.saturating_sub(1).max(1) as f32;
            match special {
                Some(Key::PageUp) => {
                    self.scroll(page);
                    return true;
                }
                Some(Key::PageDown) => {
                    self.scroll(-page);
                    return true;
                }
                _ => {}
            }
        }
        let bytes = match special {
            Some(k) => encode_key(k, mods, self.term.modes()),
            None if silent(text) => return false,
            None => encode_text(text, mods),
        };
        self.type_bytes(bytes);
        true
    }

    fn point(&self, row: i32, col: i32) -> Point {
        let (cols, rows) = self.term.size();
        let at = |v: i32, n: usize| usize::try_from(v).unwrap_or(0).min(n - 1);
        Point {
            line: self.top() + at(row, rows),
            col: at(col, cols),
        }
    }

    fn selected_text(&self) -> Option<String> {
        self.selection.map(|(a, b)| self.term.text_between(a, b))
    }
}

/// The terminal's window, with `program` in it.
pub struct View {
    window: TerminalWindow,
    inner: Rc<RefCell<Inner>>,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View")
            .field("terminal", &self.inner.borrow().term)
            .finish_non_exhaustive()
    }
}

thread_local! {
    /// The window's terminal, for the thread that says there is output.
    static CURRENT: RefCell<Option<Rc<RefCell<Inner>>>> = const { RefCell::new(None) };
}

impl View {
    /// Open a terminal; `this` is the executable to start `program` through ([`crate::pty`]).
    pub fn new(this: PathBuf, program: &Program, home: Option<PathBuf>) -> anyhow::Result<Self> {
        let window = TerminalWindow::new()?;
        let even = choose_font(&window);
        window.set_background_colour(BACKGROUND);
        window.set_cursor_colour(FOREGROUND);
        stormdesk_platform::show_os!(&window, Product);
        window.set_version(env!("CARGO_PKG_VERSION").into());
        let licences: Vec<Licence> = stormdesk_theme::third_party()
            .map(|t| Licence {
                name: t.name.into(),
                version: t.version.into(),
                licence: t.licence.into(),
            })
            .collect();
        window.set_licences(ModelRc::new(VecModel::from(licences)));
        let size = (80, 24);
        let pty = Pty::start(&this, program, home, size, || {
            // An error means the window is gone.
            let _ = slint::invoke_from_event_loop(|| {
                let inner = CURRENT.with_borrow(Clone::clone);
                if let Some(inner) = inner {
                    inner.borrow_mut().output();
                }
            });
        })?;
        let rows = Rc::new(VecModel::default());
        window.set_rows(ModelRc::from(Rc::clone(&rows)));
        let inner = Rc::new(RefCell::new(Inner {
            window: window.as_weak(),
            term: Terminal::new(size.0, size.1),
            pty: Some(pty),
            even,
            rows,
            shown: Vec::new(),
            back: 0,
            selection: None,
            anchor: None,
            name: program.name(),
        }));
        CURRENT.set(Some(Rc::clone(&inner)));

        let i = Rc::clone(&inner);
        window.on_resized(move |w, h| i.borrow_mut().resize(w, h));
        let i = Rc::clone(&inner);
        window.on_scrolled(move |up| i.borrow_mut().scroll(up));
        let i = Rc::clone(&inner);
        window.on_select_start(move |row, col| {
            let mut i = i.borrow_mut();
            i.anchor = Some(i.point(row, col));
            i.selection = None;
            i.show();
        });
        let i = Rc::clone(&inner);
        window.on_select_to(move |row, col| {
            let mut i = i.borrow_mut();
            let to = i.point(row, col);
            if let Some(from) = i.anchor
                && (i.selection.is_some() || from != to)
            {
                i.selection = Some((from, to));
                i.show();
            }
        });
        let (i, w) = (Rc::clone(&inner), window.as_weak());
        let copy = move || {
            let text = i.borrow().selected_text();
            if let (Some(text), Some(w)) = (text, w.upgrade()) {
                w.invoke_clipboard_copy(text.into());
            }
        };
        let (i, w) = (Rc::clone(&inner), window.as_weak());
        let paste = move || {
            if let Some(w) = w.upgrade() {
                let text = w.invoke_clipboard_text();
                let bytes = i.borrow().term.paste(&text);
                i.borrow_mut().type_bytes(bytes);
            }
        };
        window.on_copy(copy.clone());
        window.on_paste(paste.clone());
        // The middle button pastes what is selected here; other windows' selections are not
        // reachable through the toolkit.
        let i = Rc::clone(&inner);
        window.on_paste_primary(move || {
            let text = i.borrow().selected_text();
            if let Some(text) = text {
                let bytes = i.borrow().term.paste(&text);
                i.borrow_mut().type_bytes(bytes);
            }
        });
        let i = Rc::clone(&inner);
        window.on_key(move |text, shift, alt, control| {
            if control && shift {
                match text.to_lowercase().as_str() {
                    "c" => {
                        copy();
                        return true;
                    }
                    "v" => {
                        paste();
                        return true;
                    }
                    _ => {}
                }
            }
            let mods = Mods {
                shift,
                alt,
                control,
            };
            i.borrow_mut().key(&text, mods)
        });
        let i = Rc::clone(&inner);
        window.on_focus_changed(move || {
            // Also called while the window is set up, when there is nothing to draw yet.
            if let Ok(mut i) = i.try_borrow_mut() {
                i.show();
            }
        });
        inner.borrow_mut().show();
        Ok(Self { window, inner })
    }

    /// Follow the user's light or dark scheme (TERM-010) and size of text (TERM-012).
    pub fn follow_settings(&self) -> std::io::Result<()> {
        let window = self.window.as_weak();
        let keys = &[
            COLOR_SCHEME,
            HIGH_CONTRAST,
            TEXT_SIZE,
            TERMINAL_TEXT_SIZE,
            FONT,
            TERMINAL_FONT,
        ];
        stormdesk_platform::settings::follow_in_window(keys, move |values| {
            if let Some(w) = window.upgrade() {
                apply(&w, values);
            }
        })
    }

    /// Show the window until it is closed or the program ends.
    pub fn run(&self) -> Result<(), PlatformError> {
        self.window.run()
    }

    /// The screen's text, for tests.
    pub fn text(&self) -> Vec<String> {
        let i = self.inner.borrow();
        let top = i.top();
        (top..top + i.term.size().1)
            .filter_map(|l| i.term.line(l).map(Line::text))
            .collect()
    }

    /// The window, for tests to drive.
    pub fn window(&self) -> &TerminalWindow {
        &self.window
    }
}

/// Take the values of settings.
fn apply(window: &TerminalWindow, values: &Values) {
    for (id, value) in values {
        let scale = f32::from(text_size(value)) / 100.0;
        match id.as_str() {
            COLOR_SCHEME => window.set_dark(value == "dark"),
            HIGH_CONTRAST => window.global::<Tokens>().set_contrast(value == "true"),
            TEXT_SIZE => window.global::<Tokens>().set_text_scale(scale),
            TERMINAL_TEXT_SIZE => window.set_own_scale(scale),
            FONT => window.global::<Tokens>().set_font(value.into()),
            TERMINAL_FONT => {
                let even = use_font(window, value);
                if let Some(inner) = CURRENT.with_borrow(Clone::clone) {
                    let mut i = inner.borrow_mut();
                    i.even = even;
                    i.show();
                }
            }
            _ => {}
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        CURRENT.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(input: &str) -> Line {
        let mut t = Terminal::new(12, 1);
        t.feed(input.as_bytes());
        t.line(0).cloned().unwrap_or(Line {
            cells: Vec::new(),
            wrapped: false,
        })
    }

    #[test]
    fn like_cells_are_one_run() {
        let r = runs(&line("ab\x1b[31mcd\x1b[m漢e"), true, None, |_| false);
        let texts: Vec<(&str, i32, i32)> = r
            .iter()
            .map(|r| (r.text.as_str(), r.col, r.cells))
            .collect();
        assert_eq!(
            texts,
            [("ab", 0, 2), ("cd", 2, 2), ("漢", 4, 2), ("e", 6, 1)]
        );
        assert!(!r[0].filled);
        assert!(runs(&line(""), true, None, |_| false).is_empty());
    }

    #[test]
    fn cursor_and_selection_show() {
        let r = runs(&line("abc"), true, Some(1), |c| c == 2);
        assert_eq!(r.len(), 3);
        assert_eq!((r[1].fg, r[1].bg), (BACKGROUND, FOREGROUND));
        assert_eq!(r[2].bg, SELECTION);
        // The cursor after the text is drawn too.
        assert_eq!(runs(&line("a"), true, Some(1), |_| false).len(), 2);
    }

    /// TERM-011: without a monospace font every character starts at its own cell.
    #[test]
    fn an_uneven_font_is_drawn_cell_by_cell() {
        let r = runs(&line("ab c"), false, None, |_| false);
        let at: Vec<(&str, i32, i32)> = r
            .iter()
            .map(|r| (r.text.as_str(), r.col, r.cells))
            .collect();
        assert_eq!(at, [("a", 0, 1), ("b", 1, 1), (" ", 2, 1), ("c", 3, 1)]);
    }

    #[test]
    fn keys_from_the_toolkit() {
        let text = |k: SlintKey| SharedString::from(char::from(k));
        assert_eq!(special(&text(SlintKey::UpArrow)), Some(Key::Up));
        assert_eq!(special(&text(SlintKey::F12)), Some(Key::Function(12)));
        assert_eq!(special("a"), None);
        assert!(silent(&text(SlintKey::Shift)) && silent(&text(SlintKey::Control)));
        assert!(!silent("a") && !silent("\u{e9}"));
    }
}
