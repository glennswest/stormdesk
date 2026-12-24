//! What of the log shows (BOOT-006).

use std::collections::VecDeque;

use stormdesk_proto::login::LogLine;

const KEPT: usize = 5000;

/// The choices of how much shows, and the least severe level of each.
pub const LEVELS: [(&str, u8); 4] = [
    ("Everything", 7),
    ("Information", 6),
    ("Warnings", 4),
    ("Errors", 3),
];

#[derive(Debug)]
pub struct Lines {
    all: VecDeque<LogLine>,
    level: u8,
    /// In lower case.
    search: String,
    /// Matching lines below the last that shows.
    below: usize,
    room: usize,
}

impl Default for Lines {
    fn default() -> Self {
        Self {
            all: VecDeque::new(),
            level: LEVELS[0].1,
            search: String::new(),
            below: 0,
            room: 1,
        }
    }
}

impl Lines {
    fn matches(&self, line: &LogLine) -> bool {
        line.level <= self.level
            && (self.search.is_empty()
                || line.text.to_lowercase().contains(&self.search)
                || line.source.to_lowercase().contains(&self.search))
    }

    fn matching(&self) -> usize {
        self.all.iter().filter(|l| self.matches(l)).count()
    }

    /// Scrolled up, what shows stays; at the newest, the new ones show.
    pub fn add(&mut self, lines: Vec<LogLine>) {
        if self.below > 0 {
            self.below += lines.iter().filter(|l| self.matches(l)).count();
        }
        self.all.extend(lines);
        let over = self.all.len().saturating_sub(KEPT);
        self.all.drain(..over);
        self.scroll(0);
    }

    /// Show lines up to `level` with `search` in them, in `room` rows, from the newest where that
    /// is another choice than before.
    pub fn choose(&mut self, level: u8, search: &str, room: usize) {
        let search = search.trim().to_lowercase();
        if (level, &search) != (self.level, &self.search) {
            self.below = 0;
        }
        (self.level, self.search, self.room) = (level, search, room.max(1));
        self.scroll(0);
    }

    /// Up by `by` lines, or down where it is negative, as far as there are any.
    pub fn scroll(&mut self, by: isize) {
        let most = self.matching().saturating_sub(self.room);
        self.below = self.below.saturating_add_signed(by).min(most);
    }

    pub fn below(&self) -> usize {
        self.below
    }

    /// The lines that show, the oldest first.
    pub fn shown(&self) -> Vec<&LogLine> {
        let mut lines: Vec<&LogLine> = self
            .all
            .iter()
            .rev()
            .filter(|l| self.matches(l))
            .skip(self.below)
            .take(self.room)
            .collect();
        lines.reverse();
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: u8, text: &str) -> LogLine {
        LogLine {
            time: 0,
            level,
            source: "kernel".into(),
            text: text.into(),
        }
    }

    fn texts(lines: &Lines) -> Vec<&str> {
        lines.shown().iter().map(|l| l.text.as_str()).collect()
    }

    /// BOOT-006-a.
    #[test]
    fn boot_006_a_limits_and_scrolling() {
        let mut lines = Lines::default();
        lines.choose(7, "", 2);
        lines.add(vec![
            line(3, "Disk one"),
            line(6, "disk two"),
            line(4, "link"),
            line(4, "disk three"),
        ]);
        assert_eq!(texts(&lines), ["link", "disk three"]);
        lines.choose(4, " DISK", 2);
        assert_eq!(texts(&lines), ["Disk one", "disk three"]);

        lines.choose(7, "", 2);
        lines.scroll(1);
        assert_eq!(texts(&lines), ["disk two", "link"]);
        lines.add(vec![line(7, "new")]);
        assert_eq!(texts(&lines), ["disk two", "link"], "it stays");
        assert_eq!(lines.below(), 2);
        lines.scroll(100);
        assert_eq!(texts(&lines), ["Disk one", "disk two"], "the oldest");
        lines.scroll(isize::MIN);
        assert_eq!(texts(&lines), ["disk three", "new"]);
        lines.choose(7, "kernel", 9);
        assert_eq!(lines.shown().len(), 5, "who said it counts");
    }

    #[test]
    fn the_oldest_go() {
        let mut lines = Lines::default();
        lines.add((0..KEPT + 5).map(|i| line(6, &i.to_string())).collect());
        lines.choose(7, "", KEPT * 2);
        assert_eq!(lines.shown().len(), KEPT);
        assert_eq!(lines.shown()[0].text, "5");
    }
}
