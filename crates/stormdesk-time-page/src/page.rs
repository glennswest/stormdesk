//! The Date & Time page of `stormsettings` (SET-017). Settings draws it; this says what is on it.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use chrono::{Datelike as _, Local};
use stormdesk_model::calendar::Date;
use stormsettings_api::{Context, Control, Event, Level, Page, Row, Section, View};

use crate::service::{Status, ask, found, offset, status, written, zones};

/// Whether the clock follows the network.
const NETWORK: &str = "network-time";
/// The date and time, written by hand.
const BY_HAND: &str = "time-by-hand";
/// Where a city is looked for.
const CITY: &str = "city";
/// Before the name of a zone that was found, in its row's id.
const ZONE: &str = "zone:";

/// What the service said, on a thread that waited for it.
#[derive(Debug)]
struct Answer {
    changed: Result<(), String>,
    now: Result<Status, String>,
    /// The zones there are, where they were not known.
    zones: Vec<String>,
}

/// The page.
#[derive(Debug)]
pub struct TimePage {
    socket: PathBuf,
    /// How the clock is set, once the service said so.
    clock: Option<Result<Status, String>>,
    /// Why something was not done.
    said: String,
    busy: bool,
    by_hand: String,
    city: String,
    zones: Vec<String>,
    /// The zones found, each with its offset from UTC.
    found: Vec<(String, String)>,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
}

impl TimePage {
    /// The page, for the service at `socket`.
    pub fn new(socket: PathBuf) -> Self {
        let (sender, answers) = channel();
        Self {
            socket,
            clock: None,
            said: String::new(),
            busy: false,
            by_hand: String::new(),
            city: String::new(),
            zones: Vec::new(),
            found: Vec::new(),
            sender,
            answers,
        }
    }

    /// Send `line`, if any, and ask how the clock is set then, on a thread of its own.
    fn work(&mut self, line: Option<String>, cx: &Context) {
        let (socket, sender, waker) = (self.socket.clone(), self.sender.clone(), cx.waker());
        let unknown = self.zones.is_empty();
        let work = move || {
            let answer = Answer {
                changed: line.map_or(Ok(()), |l| ask(&socket, &l).map(|_| ())),
                now: status(&socket),
                zones: if unknown {
                    zones(&socket).unwrap_or_default()
                } else {
                    Vec::new()
                },
            };
            // An error means the page is gone.
            if sender.send(answer).is_ok()
                && let Some(wake) = waker
            {
                wake();
            }
        };
        let name = "time-service".to_owned();
        match std::thread::Builder::new().name(name).spawn(work) {
            Ok(_) => self.busy = true,
            Err(e) => self.said = format!("Not changed: {e}"),
        }
    }

    /// Take what the service said since.
    fn hear(&mut self) {
        while let Ok(answer) = self.answers.try_recv() {
            self.busy = false;
            self.said = match answer.changed {
                Ok(()) => String::new(),
                Err(why) => format!("Not changed: {why}"),
            };
            self.clock = Some(answer.now);
            if !answer.zones.is_empty() {
                self.zones = answer.zones;
            }
        }
    }

    fn look_for(&mut self, city: String) {
        let all = found(&self.zones, &city);
        self.found = all.into_iter().map(|z| (z.clone(), offset(z))).collect();
        self.city = city;
    }

    /// The switch, and the clock by hand while it is off.
    fn setting(&self, clock: &Status) -> Section {
        let step = match (clock.network, clock.synchronized) {
            (false, _) => "",
            (true, true) => "In step",
            (true, false) => "Not in step yet",
        };
        let network = Row::new(NETWORK, "Time from the network")
            .subtitle(step)
            .switch(clock.network)
            .enabled(!self.busy);
        let section = Section::new("").row(network);
        if clock.network {
            return section;
        }
        let field = Control::Text {
            value: self.by_hand.clone(),
            placeholder: "2026-12-31 18:30".into(),
            password: false,
            focus: false,
        };
        let by_hand = Row::new(BY_HAND, "Date and time")
            .subtitle("Enter sets the clock")
            .control(field)
            .enabled(!self.busy);
        section.row(by_hand)
    }

    fn zone(&self, clock: &Status) -> Section {
        let field = Control::Text {
            value: self.city.clone(),
            placeholder: "Search for a city".into(),
            password: false,
            focus: false,
        };
        let now = Row::new("zone", clock.zone.as_str())
            .subtitle(format!("UTC{}", Local::now().format("%:z")));
        let section = Section::new("Time zone")
            .row(now)
            .row(Row::new(CITY, "Another zone").control(field));
        self.found.iter().fold(section, |s, (zone, offset)| {
            s.row(
                Row::new(format!("{ZONE}{zone}"), zone.as_str())
                    .subtitle(offset.as_str())
                    .clickable()
                    .enabled(!self.busy),
            )
        })
    }
}

impl Page for TimePage {
    fn render(&mut self, _: &mut Context) -> View {
        let now = Local::now();
        let today = Date {
            year: now.year(),
            month: now.month(),
            day: now.day(),
        };
        let clock = Section::new("")
            .row(Row::new("now", now.format("%H:%M:%S").to_string()).subtitle(today.long()))
            .row(Row::setting("clock.hours"));
        let mut view = View::new().refresh_ms(1000).section(clock);
        match &self.clock {
            Some(Ok(clock)) => view = view.section(self.setting(clock)).section(self.zone(clock)),
            Some(Err(why)) => {
                let text = format!("The clock cannot be changed here: {why}");
                view = view.status(Level::Warning, text);
            }
            None => {}
        }
        if !self.said.is_empty() {
            view = view.status(Level::Error, self.said.as_str());
        }
        view
    }

    fn handle(&mut self, event: Event, cx: &mut Context) {
        self.hear();
        match event {
            Event::Opened { .. } => self.work(None, cx),
            Event::Switched { id, on } if id == NETWORK => {
                self.work(Some(format!("set-ntp {on}")), cx);
            }
            Event::Edited { id, text } if id == BY_HAND => self.by_hand = text,
            Event::Submitted { id, text } if id == BY_HAND => {
                if let Some(time) = written(&text) {
                    self.by_hand.clear();
                    self.work(Some(format!("set-time {time}")), cx);
                } else {
                    self.by_hand = text;
                    self.said = "Write the date and time as 2026-12-31 18:30.".into();
                }
            }
            Event::Edited { id, text } if id == CITY => self.look_for(text),
            Event::Clicked { id } => {
                if let Some(zone) = id.strip_prefix(ZONE) {
                    self.work(Some(format!("set-timezone {zone}")), cx);
                    self.look_for(String::new());
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::{Duration, Instant};

    use stormdesk_proto::settings::{CLOCK_HOURS, Kind as DeskKind, key};
    use stormsettings_api::{Driver, FromPage, Kind, Manifest, SettingsIn, ToPage};

    use super::*;
    use crate::service::tests::service;

    const CHICAGO: &str =
        r#"{"ok":true,"status":{"Timezone":"America/Chicago","NTP":true,"NTPSynchronized":true}}"#;
    const BY_HAND_NOW: &str = r#"{"ok":true,"status":{"Timezone":"America/Chicago","NTP":false}}"#;
    const TOKYO: &str = r#"{"ok":true,"status":{"Timezone":"Asia/Tokyo","NTP":false}}"#;
    const ZONES: &str = r#"{"ok":true,"timezones":["America/Chicago","Asia/Tokyo"]}"#;
    const DONE: &str = r#"{"ok":true}"#;
    const REFUSED: &str = r#"{"ok":false,"error":"only an administrator may"}"#;

    /// The page as Settings has it: what it shows, after an event.
    struct Shown {
        driver: Driver<TimePage>,
        view: View,
    }

    impl Shown {
        fn new(socket: PathBuf) -> Self {
            let mut shown = Self {
                driver: Driver::new(TimePage::new(socket), None),
                view: View::new(),
            };
            shown.tell(ToPage::Start { settings: vec![] });
            shown.event(Event::Opened { argument: None });
            shown
        }

        fn tell(&mut self, message: ToPage) {
            for m in self.driver.message(message) {
                if let FromPage::View(view) = m {
                    view.check().unwrap();
                    self.view = view;
                }
            }
        }

        fn event(&mut self, event: Event) {
            self.tell(ToPage::Event(event));
        }

        fn row(&self, id: &str) -> Option<&Row> {
            self.view.rows().find(|r| r.id == id)
        }

        fn status(&self) -> &str {
            self.view.status.as_ref().map_or("", |s| s.text.as_str())
        }

        /// Until the page is as `want` says, which a thread of its own brings.
        fn until(&mut self, want: impl Fn(&Self) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !want(self) {
                assert!(Instant::now() < end, "{:?}", self.view);
                std::thread::sleep(Duration::from_millis(5));
                self.event(Event::Tick);
            }
        }
    }

    /// SET-017-a.
    #[test]
    fn set_017_a_the_page_asks_and_changes() {
        let (path, thread) = service(
            "page",
            &[
                CHICAGO,
                ZONES,
                DONE,
                BY_HAND_NOW,
                DONE,
                BY_HAND_NOW,
                DONE,
                TOKYO,
                REFUSED,
                TOKYO,
            ],
        );
        let mut page = Shown::new(path.clone());
        page.until(|p| p.row(NETWORK).is_some());
        assert_eq!(page.row(NETWORK).unwrap().subtitle, "In step");
        assert!(page.row(BY_HAND).is_none(), "the network sets the clock");
        assert_eq!(page.row("zone").unwrap().title, "America/Chicago");

        let switch = |on| Event::Switched {
            id: NETWORK.into(),
            on,
        };
        page.event(switch(false));
        assert!(!page.row(NETWORK).unwrap().enabled, "one at a time");
        page.until(|p| p.row(BY_HAND).is_some_and(|r| r.enabled));

        let write = |text: &str| Event::Submitted {
            id: BY_HAND.into(),
            text: text.into(),
        };
        page.event(write("tomorrow"));
        assert!(page.status().starts_with("Write the date"));
        page.event(write("2026-12-31 18:30"));
        page.until(|p| p.row(BY_HAND).is_some_and(|r| r.enabled));
        assert_eq!(page.status(), "");

        page.event(Event::Edited {
            id: CITY.into(),
            text: "tok".into(),
        });
        let found = page.row("zone:Asia/Tokyo").unwrap();
        assert!(found.clickable && found.subtitle == "UTC+09:00");
        page.event(Event::Clicked {
            id: "zone:Asia/Tokyo".into(),
        });
        assert!(page.row("zone:Asia/Tokyo").is_none(), "the search is over");
        page.until(|p| p.row("zone").unwrap().title == "Asia/Tokyo");

        page.event(switch(true));
        page.until(|p| p.status() == "Not changed: only an administrator may");
        let lines = thread.join().unwrap();
        let sent: Vec<&str> = lines.iter().map(|l| l.trim_end()).collect();
        assert_eq!(
            sent,
            [
                "status",
                "list-timezones",
                "set-ntp false",
                "status",
                "set-time 2026-12-31 18:30:00",
                "status",
                "set-timezone Asia/Tokyo",
                "status",
                "set-ntp true",
                "status"
            ]
        );
        std::fs::remove_file(&path).unwrap();

        // The hours of the clock can be chosen all the same.
        let mut page = Shown::new(path);
        page.until(|p| p.status().contains("no time service"));
        assert!(page.row(NETWORK).is_none() && page.view.rows().count() == 2);
    }

    /// SET-017-b.
    #[test]
    fn set_017_b_the_manifest_is_one() {
        let m = Manifest::parse(include_str!("../manifest.toml")).unwrap();
        assert_eq!(
            (m.id.as_str(), m.title.as_str()),
            ("date-time", "Date & Time")
        );
        assert_eq!(m.settings_in, SettingsIn::Stormdesk);
        let [hours] = &m.settings[..] else {
            panic!("it has the clock's hours");
        };
        // As settingsd has the key.
        let ours = key(CLOCK_HOURS).unwrap();
        assert_eq!(hours.id, CLOCK_HOURS);
        let (Kind::Choice(all), DeskKind::Choice(known)) = (&hours.kind, &ours.kind) else {
            panic!("the hours are a choice");
        };
        assert_eq!(all, known);
        assert_eq!(hours.default.to_string(), (ours.default)().to_string());
    }
}
