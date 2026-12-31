//! The Date & Time page (SET-015), over the system's time service.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use chrono::{Datelike as _, Local, Timelike as _};
use slint::{ComponentHandle as _, ModelRc, SharedString, Timer, TimerMode, VecModel};
use stormdesk_model::calendar::Date;
use stormdesk_time_page::service::{Status, ask, found, offset, status, written, zones};

use crate::ui::{SettingsWindow, ZoneRow};

fn show_now(w: &SettingsWindow) {
    let now = Local::now();
    let today = Date {
        year: now.year(),
        month: now.month(),
        day: now.day(),
    };
    let time = format!(
        "{:02}:{:02}:{:02}",
        now.hour(),
        now.minute(),
        now.second().min(59)
    );
    w.set_time_now(time.into());
    w.set_date_now(today.long().into());
    w.set_time_offset(format!("UTC{}", now.format("%:z")).into());
}

fn show_status(w: &SettingsWindow, status: Result<Status, String>) {
    match status {
        Ok(s) => {
            w.set_time_service(true);
            w.set_time_zone(s.zone.into());
            w.set_time_network(s.network);
            w.set_time_synchronized(s.synchronized);
        }
        Err(why) => {
            w.set_time_service(false);
            w.set_time_status(format!("The clock cannot be changed here: {why}").into());
        }
    }
}

/// Send `line`, if any, on a thread of its own, and show how the clock is set then.
fn work(weak: &slint::Weak<SettingsWindow>, socket: &Path, line: Option<String>) {
    let (weak, failed, socket) = (weak.clone(), weak.clone(), socket.to_owned());
    if let Some(w) = weak.upgrade() {
        w.set_time_busy(true);
    }
    let work = move || {
        let changed = line.map_or(Ok(()), |l| ask(&socket, &l).map(|_| ()));
        let now = status(&socket);
        // An error means the window is gone.
        let _ = weak.upgrade_in_event_loop(move |w| {
            w.set_time_status(match changed {
                Ok(()) => SharedString::default(),
                Err(why) => format!("Not changed: {why}").into(),
            });
            show_status(&w, now);
            show_now(&w);
            w.set_time_busy(false);
        });
    };
    let started = std::thread::Builder::new()
        .name("time-service".into())
        .spawn(work);
    if let (Err(e), Some(w)) = (started, failed.upgrade()) {
        w.set_time_status(format!("Not changed: {e}").into());
        w.set_time_busy(false);
    }
}

/// The page, while it lives.
pub struct TimePage {
    _clock: Timer,
}

impl std::fmt::Debug for TimePage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimePage").finish_non_exhaustive()
    }
}

/// Fill the page when it opens, and make the changes that are asked for on it.
pub fn attach(w: &SettingsWindow, socket: PathBuf) -> TimePage {
    show_now(w);
    let known: Rc<RefCell<Vec<String>>> = Rc::default();
    let (weak, path) = (w.as_weak(), socket.clone());
    w.on_time_opened(move || work(&weak, &path, None));
    let (weak, path) = (w.as_weak(), socket.clone());
    w.on_zone_searched(move |text| {
        let Some(w) = weak.upgrade() else {
            return;
        };
        if known.borrow().is_empty() {
            // Read once, from this machine.
            match zones(&path) {
                Ok(all) => *known.borrow_mut() = all,
                Err(why) => w.set_time_status(why.into()),
            }
        }
        let known = known.borrow();
        let rows = found(&known, &text).into_iter().map(|zone| ZoneRow {
            zone: zone.into(),
            offset: offset(zone).into(),
        });
        w.set_zones(ModelRc::new(VecModel::from_iter(rows)));
    });
    let (weak, path) = (w.as_weak(), socket.clone());
    w.on_zone_chosen(move |zone| work(&weak, &path, Some(format!("set-timezone {zone}"))));
    let (weak, path) = (w.as_weak(), socket.clone());
    w.on_network_chosen(move |on| work(&weak, &path, Some(format!("set-ntp {on}"))));
    let weak = w.as_weak();
    w.on_time_written(move |text| {
        if let Some(time) = written(&text) {
            work(&weak, &socket, Some(format!("set-time {time}")));
        } else if let Some(w) = weak.upgrade() {
            w.set_time_status("Write the date and time as 2026-12-31 18:30.".into());
        }
    });
    let weak = w.as_weak();
    let clock = Timer::default();
    clock.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        if let Some(w) = weak.upgrade().filter(SettingsWindow::get_on_time) {
            show_now(&w);
        }
    });
    TimePage { _clock: clock }
}
