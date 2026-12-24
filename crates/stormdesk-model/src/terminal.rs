//! The terminal emulator behind `stormdesk-terminal` (specs/terminal.md): what a program's output
//! does to the screen, and what a key press sends to the program. No window and no process here.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar as _;
use vte::{Params, Parser, Perform};

/// Lines kept after they leave the top of the main screen (TERM-005).
pub const SCROLLBACK: usize = 10_000;
/// Combining marks kept with one character; more are dropped.
const MAX_MARKS: usize = 4;
const TAB: usize = 8;

/// A colour a program chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Colour {
    /// The terminal's own foreground or background.
    #[default]
    Default,
    /// The palette: 0–15 the named colours, 16–231 a colour cube, 232–255 greys.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl Colour {
    /// Red, green and blue of a palette colour from 16 up; the first 16 are the theme's.
    pub fn cube(index: u8) -> Option<(u8, u8, u8)> {
        let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        match index {
            0..=15 => None,
            16..=231 => {
                let i = index - 16;
                Some((level(i / 36), level(i / 6 % 6), level(i % 6)))
            }
            232..=255 => {
                let v = 8 + (index - 232) * 10;
                Some((v, v, v))
            }
        }
    }
}

/// How a cell looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub fg: Colour,
    pub bg: Colour,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strike: bool,
}

/// One place on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// The character and its combining marks; empty for the second half of a wide character.
    pub text: String,
    pub style: Style,
    pub wide: bool,
}

impl Cell {
    fn blank(bg: Colour) -> Self {
        Self {
            text: " ".into(),
            style: Style {
                bg,
                ..Style::default()
            },
            wide: false,
        }
    }
}

/// A row, and whether its text goes on in the next because it reached the edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}

impl Line {
    fn blank(cols: usize, bg: Colour) -> Self {
        Self {
            cells: vec![Cell::blank(bg); cols],
            wrapped: false,
        }
    }

    /// The row's text, without the blanks at its end.
    pub fn text(&self) -> String {
        let s: String = self.cells.iter().map(|c| c.text.as_str()).collect();
        s.trim_end_matches(' ').to_owned()
    }

    /// Set the width, not leaving half a wide character at the edge.
    fn resize(&mut self, cols: usize) {
        self.cells.resize(cols, Cell::blank(Colour::Default));
        if let Some(last) = self.cells.last_mut()
            && last.wide
        {
            *last = Cell::blank(last.style.bg);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Cursor {
    row: usize,
    col: usize,
    style: Style,
    /// The last column was written: the next character starts a new row.
    pending_wrap: bool,
    /// DEC line-drawing characters are selected.
    drawing: bool,
}

/// What programs switch on and off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    pub cursor_visible: bool,
    /// The arrow keys send SS3 sequences (DECCKM).
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    autowrap: bool,
    origin: bool,
    insert: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self {
            cursor_visible: true,
            application_cursor: false,
            bracketed_paste: false,
            autowrap: true,
            origin: false,
            insert: false,
        }
    }
}

/// A place in the scrollback and screen together: line 0 is the oldest line kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: usize,
    pub col: usize,
}

struct Screen {
    cols: usize,
    rows: usize,
    lines: Vec<Line>,
    /// The main screen and its cursor, while the alternate one is shown.
    main: Option<(Vec<Line>, Cursor)>,
    scrollback: VecDeque<Line>,
    cursor: Cursor,
    saved: Cursor,
    /// First and last row that scroll.
    region: (usize, usize),
    tabs: Vec<bool>,
    modes: Modes,
    title: Option<String>,
    replies: Vec<u8>,
    /// The last character printed, for REP.
    last: Option<char>,
}

/// A terminal: feed it a program's output, and show [`line`](Self::line)s of it.
pub struct Terminal {
    parser: Parser,
    screen: Screen,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminal")
            .field("size", &self.size())
            .field("cursor", &self.screen.cursor)
            .finish_non_exhaustive()
    }
}

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        let (cols, rows) = (cols.max(2), rows.max(1));
        Self {
            parser: Parser::new(),
            screen: Screen {
                cols,
                rows,
                lines: vec![Line::blank(cols, Colour::Default); rows],
                main: None,
                scrollback: VecDeque::new(),
                cursor: Cursor::default(),
                saved: Cursor::default(),
                region: (0, rows - 1),
                tabs: tab_stops(cols),
                modes: Modes::default(),
                title: None,
                replies: Vec::new(),
                last: None,
            },
        }
    }

    /// Take a program's output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.screen, bytes);
    }

    /// What to send back to the program: answers to its status requests.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.screen.replies)
    }

    /// Columns and rows.
    pub fn size(&self) -> (usize, usize) {
        (self.screen.cols, self.screen.rows)
    }

    pub fn modes(&self) -> Modes {
        self.screen.modes
    }

    /// The title the program set (TERM-008).
    pub fn title(&self) -> Option<&str> {
        self.screen.title.as_deref()
    }

    /// Lines in the scrollback: the screen's first row is this line.
    pub fn history(&self) -> usize {
        self.screen.scrollback.len()
    }

    /// Line `i` of the scrollback and the screen together.
    pub fn line(&self, i: usize) -> Option<&Line> {
        let h = self.history();
        if i < h {
            self.screen.scrollback.get(i)
        } else {
            self.screen.lines.get(i - h)
        }
    }

    /// Where the cursor is.
    pub fn cursor(&self) -> Point {
        Point {
            line: self.history() + self.screen.cursor.row,
            col: self.screen.cursor.col,
        }
    }

    /// TERM-006: change the size. Rows that no longer fit above the cursor go to the scrollback.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.screen.resize(cols.max(2), rows.max(1));
    }

    /// TERM-007: the text from `a` to `b`, both included, in either order.
    pub fn text_between(&self, a: Point, b: Point) -> String {
        let (from, to) = (a.min(b), a.max(b));
        let mut out = String::new();
        for i in from.line..=to.line {
            let Some(line) = self.line(i) else { break };
            let first = if i == from.line { from.col } else { 0 };
            let last = if i == to.line { to.col } else { usize::MAX };
            let part: String = line
                .cells
                .iter()
                .enumerate()
                .filter(|(c, _)| (first..=last).contains(c))
                .map(|(_, c)| c.text.as_str())
                .collect();
            if line.wrapped {
                out.push_str(&part);
            } else {
                out.push_str(part.trim_end_matches(' '));
                if i < to.line {
                    out.push('\n');
                }
            }
        }
        out
    }

    /// What pasting `text` sends (TERM-007, TERM-009).
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let clean: String = text
            .replace("\r\n", "\n")
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\r'))
            .map(|c| if c == '\n' { '\r' } else { c })
            .collect();
        if self.screen.modes.bracketed_paste {
            format!("\x1b[200~{clean}\x1b[201~").into_bytes()
        } else {
            clean.into_bytes()
        }
    }
}

/// A key that is not text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Backspace,
    Enter,
    Tab,
    Escape,
    /// F1 to F12.
    Function(u8),
}

/// The modifiers held with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

/// What `key` sends to a program.
pub fn encode_key(key: Key, mods: Mods, modes: Modes) -> Vec<u8> {
    let code = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control);
    // A letter-ended sequence, and a number-ended one, each with the modifiers where held.
    let letter = |c: char, ss3: bool| match (code, ss3) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{code}{c}"),
    };
    let number = |n: u8| match code {
        1 => format!("\x1b[{n}~"),
        _ => format!("\x1b[{n};{code}~"),
    };
    let app = modes.application_cursor;
    let plain = |s: &str| {
        if mods.alt {
            format!("\x1b{s}")
        } else {
            s.to_owned()
        }
    };
    match key {
        Key::Up => letter('A', app),
        Key::Down => letter('B', app),
        Key::Right => letter('C', app),
        Key::Left => letter('D', app),
        Key::Home => letter('H', app),
        Key::End => letter('F', app),
        Key::Insert => number(2),
        Key::Delete => number(3),
        Key::PageUp => number(5),
        Key::PageDown => number(6),
        Key::Backspace => plain(if mods.control { "\x08" } else { "\x7f" }),
        Key::Enter => plain("\r"),
        Key::Tab if mods.shift => "\x1b[Z".into(),
        Key::Tab => plain("\t"),
        Key::Escape => plain("\x1b"),
        Key::Function(n @ 1..=4) => letter(char::from(b'P' + n - 1), true),
        Key::Function(n @ 5..=12) => number([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        Key::Function(_) => String::new(),
    }
    .into_bytes()
}

/// What typing `text` sends: control characters with Ctrl, an escape before it with Alt.
pub fn encode_text(text: &str, mods: Mods) -> Vec<u8> {
    let mut out = Vec::new();
    if mods.alt {
        out.push(0x1b);
    }
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if mods.control => match c.to_ascii_lowercase() {
            c @ 'a'..='z' => out.push(c as u8 - b'a' + 1),
            ' ' | '@' | '2' => out.push(0),
            '[' | '3' => out.push(0x1b),
            '\\' | '4' => out.push(0x1c),
            ']' | '5' => out.push(0x1d),
            '^' | '6' => out.push(0x1e),
            '_' | '/' | '7' => out.push(0x1f),
            '?' | '8' => out.push(0x7f),
            _ => out.extend_from_slice(text.as_bytes()),
        },
        _ => out.extend_from_slice(text.as_bytes()),
    }
    out
}

fn tab_stops(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c > 0 && c % TAB == 0).collect()
}

/// The DEC line-drawing set.
fn drawing(c: char) -> char {
    const SET: [char; 31] = [
        '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─',
        '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
    ];
    match c {
        '`'..='~' => SET[c as usize - '`' as usize],
        c => c,
    }
}

impl Screen {
    fn blank(&self) -> Cell {
        Cell::blank(self.cursor.style.bg)
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        let fit =
            |lines: &mut Vec<Line>, cursor: &mut Cursor, mut gone: Option<&mut VecDeque<Line>>| {
                // Blank rows below the cursor go first, then rows from the top.
                while lines.len() > rows && lines.len() > cursor.row + 1 {
                    lines.pop();
                }
                while lines.len() > rows {
                    let top = lines.remove(0);
                    if let Some(back) = gone.as_deref_mut() {
                        back.push_back(top);
                    }
                    cursor.row = cursor.row.saturating_sub(1);
                }
                while lines.len() < rows {
                    lines.push(Line::blank(cols, Colour::Default));
                }
                for l in lines.iter_mut() {
                    l.resize(cols);
                }
                cursor.col = cursor.col.min(cols - 1);
                cursor.pending_wrap = false;
            };
        let back = &mut self.scrollback;
        match &mut self.main {
            Some((lines, cursor)) => {
                fit(lines, cursor, Some(back));
                fit(&mut self.lines, &mut self.cursor, None);
            }
            None => fit(&mut self.lines, &mut self.cursor, Some(back)),
        }
        while self.scrollback.len() > SCROLLBACK {
            self.scrollback.pop_front();
        }
        self.saved.row = self.saved.row.min(rows - 1);
        self.saved.col = self.saved.col.min(cols - 1);
        self.cols = cols;
        self.rows = rows;
        self.region = (0, rows - 1);
        self.tabs = tab_stops(cols);
    }

    /// Move the region's rows up by `n`; rows that leave the top of the main screen are kept.
    fn scroll_up(&mut self, top: usize, n: usize) {
        let bottom = self.region.1;
        let bg = self.cursor.style.bg;
        for _ in 0..n.min(bottom + 1 - top) {
            let line = self.lines.remove(top);
            if top == 0 && self.main.is_none() {
                self.scrollback.push_back(line);
                if self.scrollback.len() > SCROLLBACK {
                    self.scrollback.pop_front();
                }
            }
            self.lines.insert(bottom, Line::blank(self.cols, bg));
        }
    }

    fn scroll_down(&mut self, top: usize, n: usize) {
        let bottom = self.region.1;
        let bg = self.cursor.style.bg;
        for _ in 0..n.min(bottom + 1 - top) {
            self.lines.remove(bottom);
            self.lines.insert(top, Line::blank(self.cols, bg));
        }
    }

    fn line_feed(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.region.1 {
            self.scroll_up(self.region.0, 1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.region.0 {
            self.scroll_down(self.region.0, 1);
        } else {
            self.cursor.row = self.cursor.row.saturating_sub(1);
        }
    }

    /// Put the cursor at a row and column counted from 0, from the region's top in origin mode.
    fn go_to(&mut self, row: usize, col: usize) {
        let (first, last) = if self.modes.origin {
            self.region
        } else {
            (0, self.rows - 1)
        };
        self.cursor.row = first.saturating_add(row).min(last);
        self.cursor.col = col.min(self.cols - 1);
        self.cursor.pending_wrap = false;
    }

    /// Move by rows, stopping at the region's edge when inside it.
    fn move_rows(&mut self, down: bool, n: usize) {
        let row = self.cursor.row;
        self.cursor.row = if down {
            let end = if row <= self.region.1 {
                self.region.1
            } else {
                self.rows - 1
            };
            row.saturating_add(n).min(end)
        } else {
            let end = if row >= self.region.0 {
                self.region.0
            } else {
                0
            };
            row.saturating_sub(n).max(end)
        };
        self.cursor.pending_wrap = false;
    }

    /// Blank `cols` of a row, with the other half of any wide character cut in two.
    fn erase(&mut self, row: usize, cols: std::ops::Range<usize>) {
        let blank = self.blank();
        let cells = &mut self.lines[row].cells;
        let end = cols.end.min(cells.len());
        if cols.start >= end {
            return;
        }
        if cells[cols.start].text.is_empty() && cols.start > 0 {
            cells[cols.start - 1] = blank.clone();
        }
        if end < cells.len() && cells[end].text.is_empty() {
            cells[end] = blank.clone();
        }
        cells[cols.start..end].fill(blank);
        if end == self.cols {
            self.lines[row].wrapped = false;
        }
    }

    fn put(&mut self, c: char) {
        let c = if self.cursor.drawing { drawing(c) } else { c };
        let width = c.width().unwrap_or(0);
        if width == 0 {
            self.combine(c);
            return;
        }
        self.last = Some(c);
        if self.cursor.pending_wrap || self.cursor.col + width > self.cols {
            if self.modes.autowrap {
                self.lines[self.cursor.row].wrapped = true;
                self.cursor.col = 0;
                self.line_feed();
            } else {
                self.cursor.col = self.cols - width;
            }
        }
        let (row, col) = (self.cursor.row, self.cursor.col);
        if self.modes.insert {
            self.insert_blanks(width);
        }
        self.erase(row, col..col + width);
        let style = self.cursor.style;
        self.lines[row].cells[col] = Cell {
            text: c.into(),
            style,
            wide: width == 2,
        };
        if width == 2 {
            self.lines[row].cells[col + 1] = Cell {
                text: String::new(),
                style,
                wide: false,
            };
        }
        if col + width >= self.cols {
            self.cursor.col = self.cols - 1;
            self.cursor.pending_wrap = self.modes.autowrap;
        } else {
            self.cursor.col = col + width;
        }
    }

    /// Add a combining mark to the character before the cursor.
    fn combine(&mut self, mark: char) {
        let mut col = if self.cursor.pending_wrap {
            self.cursor.col
        } else if self.cursor.col > 0 {
            self.cursor.col - 1
        } else {
            return;
        };
        let cells = &mut self.lines[self.cursor.row].cells;
        if cells[col].text.is_empty() && col > 0 {
            col -= 1;
        }
        if cells[col].text.chars().count() <= MAX_MARKS {
            cells[col].text.push(mark);
        }
    }

    fn insert_blanks(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let blank = self.blank();
        let cols = self.cols;
        let line = &mut self.lines[row];
        for _ in 0..n.min(cols - col) {
            line.cells.insert(col, blank.clone());
        }
        line.resize(cols);
    }

    fn delete_chars(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let n = n.min(self.cols - col);
        self.erase(row, col..col + n);
        let blank = self.blank();
        let cells = &mut self.lines[row].cells;
        cells.drain(col..col + n);
        cells.resize(self.cols, blank);
    }

    fn alternate(&mut self, on: bool) {
        if on && self.main.is_none() {
            let blank = vec![Line::blank(self.cols, Colour::Default); self.rows];
            self.main = Some((std::mem::replace(&mut self.lines, blank), self.cursor));
        } else if !on && let Some((lines, cursor)) = self.main.take() {
            self.lines = lines;
            self.cursor = cursor;
        }
        self.region = (0, self.rows - 1);
    }

    fn private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.application_cursor = on,
            6 => {
                self.modes.origin = on;
                self.go_to(0, 0);
            }
            7 => self.modes.autowrap = on,
            25 => self.modes.cursor_visible = on,
            47 | 1047 | 1049 => self.alternate(on),
            1048 if on => self.saved = self.cursor,
            1048 => self.cursor = self.saved,
            2004 => self.modes.bracketed_paste = on,
            _ => {}
        }
    }

    /// SGR (TERM-003).
    fn style(&mut self, params: &Params) {
        let s = &mut self.cursor.style;
        if params.is_empty() {
            *s = Style::default();
        }
        let mut it = params.iter();
        while let Some(p) = it.next() {
            match p[0] {
                0 => *s = Style::default(),
                1 => s.bold = true,
                2 => s.dim = true,
                3 => s.italic = true,
                4 => s.underline = p.get(1) != Some(&0),
                7 => s.inverse = true,
                9 => s.strike = true,
                21 | 22 => (s.bold, s.dim) = (false, false),
                23 => s.italic = false,
                24 => s.underline = false,
                27 => s.inverse = false,
                29 => s.strike = false,
                n @ 30..=37 => s.fg = Colour::Indexed((n - 30) as u8),
                n @ 40..=47 => s.bg = Colour::Indexed((n - 40) as u8),
                n @ 90..=97 => s.fg = Colour::Indexed((n - 90 + 8) as u8),
                n @ 100..=107 => s.bg = Colour::Indexed((n - 100 + 8) as u8),
                39 => s.fg = Colour::Default,
                49 => s.bg = Colour::Default,
                n @ (38 | 48) => {
                    // The parts come as sub-parameters (38:2::r:g:b) or as parameters (38;2;r;g;b).
                    let colour = if p.len() > 1 {
                        extended(p[1], &p[2..])
                    } else {
                        let kind = it.next().map_or(0, |k| k[0]);
                        let count = if kind == 2 { 3 } else { 1 };
                        let parts: Vec<u16> = it.by_ref().take(count).map(|v| v[0]).collect();
                        extended(kind, &parts)
                    };
                    if let Some(c) = colour {
                        *(if n == 38 { &mut s.fg } else { &mut s.bg }) = c;
                    }
                }
                _ => {}
            }
        }
    }
}

/// The colour of SGR 38 or 48: `kind` 5 the palette, 2 red, green and blue (the last three).
fn extended(kind: u16, parts: &[u16]) -> Option<Colour> {
    let byte = |v: u16| u8::try_from(v).ok();
    match (kind, parts) {
        (5, [i, ..]) => Some(Colour::Indexed(byte(*i)?)),
        (2, [.., r, g, b]) => Some(Colour::Rgb(byte(*r)?, byte(*g)?, byte(*b)?)),
        _ => None,
    }
}

impl Perform for Screen {
    fn print(&mut self, c: char) {
        self.put(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                self.cursor.col = self.cursor.col.saturating_sub(1);
                self.cursor.pending_wrap = false;
            }
            b'\t' => {
                let next = (self.cursor.col + 1..self.cols).find(|c| self.tabs[*c]);
                self.cursor.col = next.unwrap_or(self.cols - 1);
                self.cursor.pending_wrap = false;
            }
            b'\n' | 0x0b | 0x0c => self.line_feed(),
            b'\r' => {
                self.cursor.col = 0;
                self.cursor.pending_wrap = false;
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell: bool) {
        // Only the title is taken; nothing is ever answered (TERM-009).
        if let [b"0" | b"2", title @ ..] = params {
            let title = title
                .iter()
                .map(|p| String::from_utf8_lossy(p))
                .collect::<Vec<_>>()
                .join(";");
            let title: String = title
                .chars()
                .filter(|c| !c.is_control())
                .take(256)
                .collect();
            self.title = (!title.is_empty()).then_some(title);
        }
    }

    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let nth = |i: usize| params.iter().nth(i).map_or(0, |p| p[0]);
        // A count: absent and 0 mean 1.
        let count = |i: usize| usize::from(nth(i).max(1));
        match (inter, action) {
            ([], '@') => self.insert_blanks(count(0)),
            ([], 'A') => self.move_rows(false, count(0)),
            ([], 'B' | 'e') => self.move_rows(true, count(0)),
            ([], 'C' | 'a') => {
                self.cursor.col = (self.cursor.col + count(0)).min(self.cols - 1);
                self.cursor.pending_wrap = false;
            }
            ([], 'D') => {
                self.cursor.col = self.cursor.col.saturating_sub(count(0));
                self.cursor.pending_wrap = false;
            }
            ([], 'E' | 'F') => {
                self.move_rows(action == 'E', count(0));
                self.cursor.col = 0;
            }
            ([], 'G' | '`') => {
                self.cursor.col = (count(0) - 1).min(self.cols - 1);
                self.cursor.pending_wrap = false;
            }
            ([], 'H' | 'f') => self.go_to(count(0) - 1, count(1) - 1),
            ([], 'd') => self.go_to(count(0) - 1, self.cursor.col),
            ([], 'I') => (0..count(0).min(self.cols)).for_each(|_| self.execute(b'\t')),
            ([], 'Z') => {
                for _ in 0..count(0).min(self.cols) {
                    let back = (0..self.cursor.col).rev().find(|c| self.tabs[*c]);
                    self.cursor.col = back.unwrap_or(0);
                }
                self.cursor.pending_wrap = false;
            }
            ([], 'J') => {
                let (row, col, cols) = (self.cursor.row, self.cursor.col, self.cols);
                let rows = match nth(0) {
                    0 => {
                        self.erase(row, col..cols);
                        row + 1..self.rows
                    }
                    1 => {
                        self.erase(row, 0..col + 1);
                        0..row
                    }
                    2 => 0..self.rows,
                    3 => {
                        self.scrollback.clear();
                        0..0
                    }
                    _ => 0..0,
                };
                rows.for_each(|r| self.erase(r, 0..cols));
            }
            ([], 'K') => {
                let (row, col) = (self.cursor.row, self.cursor.col);
                match nth(0) {
                    0 => self.erase(row, col..self.cols),
                    1 => self.erase(row, 0..col + 1),
                    2 => self.erase(row, 0..self.cols),
                    _ => {}
                }
            }
            ([], 'L' | 'M') if (self.region.0..=self.region.1).contains(&self.cursor.row) => {
                if action == 'L' {
                    self.scroll_down(self.cursor.row, count(0));
                } else {
                    // Deleted rows are not history, even from the top of the screen.
                    let kept = self.scrollback.len();
                    self.scroll_up(self.cursor.row, count(0));
                    self.scrollback.truncate(kept);
                }
                self.cursor.col = 0;
                self.cursor.pending_wrap = false;
            }
            ([], 'P') => self.delete_chars(count(0)),
            ([], 'S') => self.scroll_up(self.region.0, count(0)),
            ([], 'T') => self.scroll_down(self.region.0, count(0)),
            ([], 'X') => {
                let (row, col) = (self.cursor.row, self.cursor.col);
                self.erase(row, col..col.saturating_add(count(0)).min(self.cols));
            }
            ([], 'b') => {
                if let Some(c) = self.last {
                    (0..count(0).min(self.cols * self.rows)).for_each(|_| self.put(c));
                }
            }
            ([], 'c') if nth(0) == 0 => self.replies.extend_from_slice(b"\x1b[?62;22c"),
            ([b'>'], 'c') if nth(0) == 0 => self.replies.extend_from_slice(b"\x1b[>1;0;0c"),
            ([], 'g') => match nth(0) {
                0 => self.tabs[self.cursor.col] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            ([], 'h' | 'l') if nth(0) == 4 => self.modes.insert = action == 'h',
            ([b'?'], 'h' | 'l') => {
                let modes: Vec<u16> = params.iter().map(|p| p[0]).collect();
                modes
                    .into_iter()
                    .for_each(|m| self.private_mode(m, action == 'h'));
            }
            ([], 'm') => self.style(params),
            ([], 'n') => match nth(0) {
                5 => self.replies.extend_from_slice(b"\x1b[0n"),
                6 => {
                    let top = if self.modes.origin { self.region.0 } else { 0 };
                    let (r, c) = (self.cursor.row - top + 1, self.cursor.col + 1);
                    self.replies
                        .extend_from_slice(format!("\x1b[{r};{c}R").as_bytes());
                }
                _ => {}
            },
            ([b'!'], 'p') => {
                self.modes = Modes::default();
                self.region = (0, self.rows - 1);
                self.cursor.style = Style::default();
                self.cursor.drawing = false;
            }
            ([], 'r') => {
                let bottom = match nth(1) {
                    0 => self.rows,
                    n => usize::from(n).min(self.rows),
                };
                let top = count(0) - 1;
                if top + 1 < bottom {
                    self.region = (top, bottom - 1);
                    self.go_to(0, 0);
                }
            }
            ([], 's') => self.saved = self.cursor,
            ([], 'u') => self.cursor = self.saved,
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, inter: &[u8], _ignore: bool, byte: u8) {
        match (inter, byte) {
            ([], b'7') => self.saved = self.cursor,
            ([], b'8') => self.cursor = self.saved,
            ([], b'D') => self.line_feed(),
            ([], b'E') => {
                self.cursor.col = 0;
                self.line_feed();
            }
            ([], b'H') => self.tabs[self.cursor.col] = true,
            ([], b'M') => self.reverse_index(),
            ([], b'c') => {
                let scrollback = std::mem::take(&mut self.scrollback);
                *self = Terminal::new(self.cols, self.rows).screen;
                self.scrollback = scrollback;
            }
            ([b'('], set) => self.cursor.drawing = set == b'0',
            ([b'#'], b'8') => {
                for line in &mut self.lines {
                    line.cells.fill(Cell {
                        text: "E".into(),
                        ..Cell::blank(Colour::Default)
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(cols: usize, rows: usize, input: &str) -> Terminal {
        let mut t = Terminal::new(cols, rows);
        t.feed(input.as_bytes());
        t
    }

    fn screen(t: &Terminal) -> Vec<String> {
        (t.history()..t.history() + t.size().1)
            .map(|i| t.line(i).unwrap().text())
            .collect()
    }

    fn cell(t: &Terminal, row: usize, col: usize) -> Cell {
        t.line(t.history() + row).unwrap().cells[col].clone()
    }

    #[test]
    fn term_002_wide_and_combining() {
        let t = term(6, 2, "a漢e\u{301}x");
        assert_eq!(screen(&t)[0], "a漢e\u{301}x");
        assert!(cell(&t, 0, 1).wide && cell(&t, 0, 2).text.is_empty());
        assert_eq!(t.cursor().col, 5);
        // A wide character that does not fit goes to the next row whole.
        assert_eq!(screen(&term(4, 2, "abc漢")), ["abc", "漢"]);
        // Writing over half of one leaves no half behind.
        assert_eq!(screen(&term(6, 1, "漢字\x1b[2Gx"))[0], " x字");
    }

    #[test]
    fn term_003_colours_and_styles() {
        let t = term(
            10,
            1,
            "\x1b[1;38;5;196;48;2;1;2;3mX\x1b[0;91;4mY\x1b[m\x1b[38:2::9:8:7mZ",
        );
        let x = cell(&t, 0, 0).style;
        assert!(x.bold);
        assert_eq!((x.fg, x.bg), (Colour::Indexed(196), Colour::Rgb(1, 2, 3)));
        let y = cell(&t, 0, 1).style;
        assert!(y.underline && !y.bold);
        assert_eq!((y.fg, y.bg), (Colour::Indexed(9), Colour::Default));
        assert_eq!(cell(&t, 0, 2).style.fg, Colour::Rgb(9, 8, 7));
        assert_eq!(Colour::cube(196), Some((255, 0, 0)));
        assert_eq!(Colour::cube(255), Some((238, 238, 238)));
        assert_eq!(Colour::cube(15), None);
    }

    #[test]
    fn term_004_alternate_screen_leaves_no_trace() {
        let mut t = term(10, 3, "one\r\ntwo");
        let (before, cursor) = (screen(&t), t.cursor());
        t.feed(b"\x1b[?1049h\x1b[2J\x1b[Hfull\r\n\n\n\n\nscreen");
        assert_ne!(screen(&t), before);
        assert_eq!(t.history(), 0, "the alternate screen keeps no history");
        t.feed(b"\x1b[?1049l");
        assert_eq!((screen(&t), t.cursor()), (before, cursor));
    }

    #[test]
    fn term_004_editing_and_regions() {
        assert_eq!(screen(&term(8, 1, "abcdef\x1b[3G\x1b[2P"))[0], "abef");
        assert_eq!(screen(&term(8, 1, "abcdef\x1b[3G\x1b[2@"))[0], "ab  cdef");
        assert_eq!(screen(&term(8, 1, "abcdef\x1b[3G\x1b[2X"))[0], "ab  ef");
        assert_eq!(screen(&term(8, 1, "abcdef\x1b[3G\x1b[K"))[0], "ab");
        let t = term(4, 4, "a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\nX");
        assert_eq!(screen(&t), ["a", "c", "X", "d"], "only the region scrolls");
        assert_eq!(t.history(), 0);
        let t = term(4, 3, "a\r\nb\r\nc\x1b[H\x1b[M");
        assert_eq!(
            (screen(&t), t.history()),
            (vec!["b".into(), "c".into(), String::new()], 0)
        );
        assert_eq!(screen(&term(4, 3, "a\r\nb\x1b[H\x1bMz")), ["z", "a", "b"]);
        assert_eq!(screen(&term(20, 1, "a\tb"))[0], "a       b");
        assert_eq!(screen(&term(5, 1, "\x1b(0qx\x1b(Bq"))[0], "─│q");
    }

    #[test]
    fn term_004_reports() {
        let mut t = term(10, 5, "\x1b[3;4H\x1b[6n\x1b[5n\x1b[c");
        assert_eq!(t.take_replies(), b"\x1b[3;4R\x1b[0n\x1b[?62;22c");
        assert!(t.take_replies().is_empty());
    }

    #[test]
    fn term_005_scrollback() {
        let t = term(10, 3, "1\r\n2\r\n3\r\n4\r\n5");
        assert_eq!(t.history(), 2);
        let all: Vec<String> = (0..5).map(|i| t.line(i).unwrap().text()).collect();
        assert_eq!(all, ["1", "2", "3", "4", "5"]);
        assert!(t.line(5).is_none());
        let mut t = Terminal::new(4, 2);
        for _ in 0..SCROLLBACK + 50 {
            t.feed(b"x\r\n");
        }
        assert_eq!(t.history(), SCROLLBACK);
    }

    #[test]
    fn term_006_resize() {
        let mut t = term(10, 4, "1\r\n2\r\n3\r\n4");
        t.resize(10, 2);
        assert_eq!((t.history(), screen(&t)), (2, vec!["3".into(), "4".into()]));
        assert_eq!(t.cursor(), Point { line: 3, col: 1 });
        // Rows below the cursor are empty: they go before any text does.
        let mut t = term(10, 4, "1");
        t.resize(5, 2);
        assert_eq!((t.history(), t.size()), (0, (5, 2)));
        assert_eq!(screen(&t), ["1", ""]);
        t.resize(0, 0);
        t.feed("漢字abc\r\n".as_bytes());
    }

    #[test]
    fn term_007_copy() {
        let t = term(4, 3, "abcdef\r\nxy");
        let (a, b) = (Point { line: 0, col: 1 }, Point { line: 2, col: 3 });
        assert_eq!(t.text_between(a, b), "bcdef\nxy");
        assert_eq!(t.text_between(b, a), "bcdef\nxy", "dragged backwards");
    }

    #[test]
    fn term_008_title() {
        let mut t = term(4, 1, "\x1b]0;user@host: ~\x07");
        assert_eq!(t.title(), Some("user@host: ~"));
        t.feed(b"\x1b]2;a;b\x1b\\");
        assert_eq!(t.title(), Some("a;b"));
        t.feed(b"\x1b]2;\x07");
        assert_eq!(t.title(), None);
    }

    #[test]
    fn term_009_output_cannot_type() {
        // The title, the clipboard and the selection asked for; DECRQSS.
        let mut t = term(
            8,
            2,
            "\x1b]2;rm -rf\x07\x1b[21t\x1b]52;c;?\x07\x1bP$qm\x1b\\",
        );
        assert!(t.take_replies().is_empty());
        t.feed(b"\x1b[?2004h");
        assert_eq!(
            t.paste("a\x1b[201~b\nc\td"),
            b"\x1b[200~a[201~b\rc\td\x1b[201~"
        );
        t.feed(b"\x1b[?2004l");
        assert_eq!(t.paste("a\r\nb"), b"a\rb");
    }

    #[test]
    fn keys() {
        let (none, normal) = (Mods::default(), Modes::default());
        let app = Modes {
            application_cursor: true,
            ..normal
        };
        let control = Mods {
            control: true,
            ..none
        };
        assert_eq!(encode_key(Key::Up, none, normal), b"\x1b[A");
        assert_eq!(encode_key(Key::Up, none, app), b"\x1bOA");
        assert_eq!(encode_key(Key::Left, control, app), b"\x1b[1;5D");
        assert_eq!(encode_key(Key::Delete, none, normal), b"\x1b[3~");
        assert_eq!(encode_key(Key::Function(1), none, normal), b"\x1bOP");
        assert_eq!(encode_key(Key::Function(12), none, normal), b"\x1b[24~");
        assert_eq!(encode_key(Key::Backspace, none, normal), b"\x7f");
        assert_eq!(encode_text("c", control), [3]);
        assert_eq!(encode_text("é", none), "é".as_bytes());
        let alt = Mods { alt: true, ..none };
        assert_eq!(encode_text("b", alt), b"\x1bb");
    }

    /// Whatever a program sends, the terminal keeps its size and does not panic.
    #[test]
    fn any_bytes_are_safe() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut t = Terminal::new(7, 4);
        let pieces: [&[u8]; 14] = [
            b"\x1b[",
            b"\x1b",
            b";",
            b"99999",
            b"0",
            b"3",
            b"r",
            b"L",
            b"P",
            b"@",
            b"?1049h",
            b"?6h",
            "漢".as_bytes(),
            b"\n",
        ];
        for i in 0..60_000_u32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let r = seed as usize;
            if r.is_multiple_of(3) {
                t.feed(&[(r >> 8) as u8]);
            } else {
                t.feed(pieces[(r >> 8) % pieces.len()]);
            }
            if i % 500 == 0 {
                t.resize((r >> 16) % 12, (r >> 24) % 9);
            }
            let (cols, rows) = t.size();
            assert!(
                t.screen.lines.len() == rows
                    && t.screen.lines.iter().all(|l| l.cells.len() == cols)
            );
            assert!(t.screen.cursor.row < rows && t.screen.cursor.col < cols);
        }
    }
}
