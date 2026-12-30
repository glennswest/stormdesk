//! The greeter's window.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use chrono::Timelike as _;
use slint::{
    ComponentHandle as _, ModelRc, PlatformError, SharedString, Timer, TimerMode, VecModel,
};
use stormdesk_model::calendar::{self, Regional};
use stormdesk_proto::login::{GreeterRequest, LoginReply, Person};

use crate::link::{Compositor, Login, Terminals, Welcome};
use crate::ui::{GreeterWindow, Licence, Product, Someone};

/// LOGIN-011: the layouts offered after the machine's own, and what they are called.
const LAYOUTS: [(&str, &str); 14] = [
    ("us", "English (US)"),
    ("gb", "English (UK)"),
    ("de", "German"),
    ("fr", "French"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("br", "Portuguese (Brazil)"),
    ("ch", "Swiss"),
    ("se", "Swedish"),
    ("no", "Norwegian"),
    ("dk", "Danish"),
    ("fi", "Finnish"),
    ("pl", "Polish"),
];

/// LOGIN-004: the same whatever the reason.
const REFUSED: &str = "That did not work. Check the name and the password.";

fn someone(p: &Person) -> Someone {
    let shown = if p.full_name.is_empty() {
        &p.name
    } else {
        &p.full_name
    };
    let initial: String = shown
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    Someone {
        name: p.name.as_str().into(),
        shown: shown.as_str().into(),
        initial: initial.into(),
    }
}

/// The machine's layouts (`machine`, comma-separated), then the usual ones.
fn layouts(machine: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let own = machine.split(',').map(str::trim).filter(|l| !l.is_empty());
    for l in own.chain(LAYOUTS.map(|(l, _)| l)) {
        if !all.iter().any(|a| a == l) {
            all.push(l.to_owned());
        }
    }
    all
}

/// What the layout `l` is called.
fn layout_name(l: &str) -> SharedString {
    LAYOUTS
        .iter()
        .find(|(id, _)| *id == l)
        .map_or_else(|| l.to_uppercase().into(), |(_, name)| (*name).into())
}

/// LOGIN-001: the date and the time, the hours as the desktop's clock counts them.
fn clock_text(now: &chrono::DateTime<chrono::Local>, regional: Regional) -> String {
    let time = calendar::time(now.hour(), now.minute(), regional.twelve_hours);
    format!("{}  {time}", now.format("%A, %-d %B"))
}

/// The greeter on the screen.
pub struct View {
    window: GreeterWindow,
    /// Ticks for the clock and the wait after wrong passwords.
    _clock: Timer,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View").finish_non_exhaustive()
    }
}

thread_local! {
    static WINDOW: RefCell<Option<slint::Weak<GreeterWindow>>> = const { RefCell::new(None) };
}

fn answered(reply: LoginReply) {
    let Some(w) = WINDOW.with_borrow(|w| w.as_ref().and_then(slint::Weak::upgrade)) else {
        return;
    };
    match reply {
        // The daemon ends the greeter now and starts the session; until then it stays busy.
        LoginReply::Accepted
        | LoginReply::Ending
        | LoginReply::Welcome { .. }
        | LoginReply::Stages { .. }
        | LoginReply::Log { .. } => {}
        LoginReply::Refused { wait_seconds } => {
            w.set_busy(false);
            w.set_message(REFUSED.into());
            w.set_wait(i32::try_from(wait_seconds).unwrap_or(i32::MAX));
            w.invoke_again();
        }
        LoginReply::Failed { message } => {
            w.set_busy(false);
            w.set_message(message.into());
            w.invoke_again();
        }
    }
}

impl View {
    pub fn new(
        login: Login,
        welcome: &Welcome,
        terminals: Terminals,
        machine_layouts: &str,
    ) -> anyhow::Result<Self> {
        let window = GreeterWindow::new()?;
        WINDOW.set(Some(window.as_weak()));
        // The desktop's background, which shows behind it, is dark as it is.
        terminals.with(Compositor::set_dark);
        stormdesk_platform::show_os!(&window, Product);
        window.set_host(welcome.host.as_str().into());
        window.set_version(env!("CARGO_PKG_VERSION").into());
        let licences: Vec<Licence> = stormdesk_theme::third_party()
            .map(|t| Licence {
                name: t.name.into(),
                version: t.version.into(),
                licence: t.licence.into(),
            })
            .collect();
        window.set_licences(ModelRc::new(VecModel::from(licences)));
        let people: Vec<Someone> = welcome.people.iter().map(someone).collect();
        // LOGIN-001: with one account it is chosen already.
        window.set_selected(if people.len() == 1 { 0 } else { -1 });
        window.set_people(ModelRc::new(VecModel::from(people)));

        let requests = login.in_background(|reply| {
            // An error means the window is gone.
            let _ = slint::invoke_from_event_loop(move || answered(reply));
        })?;
        let ask = move |requests: &mpsc::Sender<GreeterRequest>, r| {
            if requests.send(r).is_err() {
                answered(LoginReply::Failed {
                    message: "The login service does not answer.".into(),
                });
            }
        };
        let (weak, tx) = (window.as_weak(), requests.clone());
        window.on_login(move |name, password| {
            if name.is_empty() {
                return;
            }
            if let Some(w) = weak.upgrade() {
                w.set_busy(true);
                w.set_message("".into());
            }
            ask(
                &tx,
                GreeterRequest::Login {
                    name: name.into(),
                    password: password.into(),
                },
            );
        });
        let tx = requests.clone();
        window.on_restart(move || ask(&tx, GreeterRequest::Restart));
        let tx = requests;
        window.on_shut_down(move || ask(&tx, GreeterRequest::ShutDown));

        let layouts = layouts(machine_layouts);
        let names = layouts.iter().map(|l| layout_name(l));
        window.set_layouts(ModelRc::new(VecModel::from_iter(names)));
        window.on_layout_chosen(move |i| {
            if let Some(layout) = usize::try_from(i).ok().and_then(|i| layouts.get(i)) {
                terminals.with(|c| c.set_layout(layout));
            }
        });

        let clock = Timer::default();
        let weak = window.as_weak();
        let regional = Regional::of_environment(|v| std::env::var(v).ok());
        let tick = Rc::new(move || {
            if let Some(w) = weak.upgrade() {
                let now = chrono::Local::now();
                w.set_clock(clock_text(&now, regional).into());
                w.set_wait((w.get_wait() - 1).max(0));
            }
        });
        tick();
        clock.start(TimerMode::Repeated, Duration::from_secs(1), move || tick());
        window.invoke_start();
        Ok(Self {
            window,
            _clock: clock,
        })
    }

    pub fn run(&self) -> Result<(), PlatformError> {
        self.window.run()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_shown() {
        let p = |name: &str, full: &str| {
            let s = someone(&Person {
                name: name.into(),
                full_name: full.into(),
            });
            (s.shown.to_string(), s.initial.to_string())
        };
        assert_eq!(p("ann", "émile Lee"), ("émile Lee".into(), "É".into()));
        assert_eq!(p("ann", ""), ("ann".into(), "A".into()));
    }

    /// LOGIN-001-d: twice 12 hours where the machine's language writes them so, else 24.
    #[test]
    fn login_001_clock_by_the_locale() {
        use chrono::TimeZone as _;
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 30, 15, 20, 0)
            .earliest()
            .expect("a time that exists");
        let shown = |locale| clock_text(&now, Regional::of(locale));
        assert_eq!(shown("en_US.UTF-8"), "Wednesday, 30 December  3:20 PM");
        assert_eq!(shown("de_DE.UTF-8"), "Wednesday, 30 December  15:20");
        assert_eq!(shown("C.UTF-8"), "Wednesday, 30 December  15:20");
    }

    /// LOGIN-011: the machine's layouts come first, none twice.
    #[test]
    fn login_011_layouts() {
        let l = layouts("de, us");
        assert_eq!(l[..3], ["de", "us", "gb"]);
        assert_eq!(l.len(), LAYOUTS.len());
        assert_eq!(layouts("")[0], "us");
        assert_eq!(layout_name("de"), "German");
        assert_eq!(layout_name("cz"), "CZ");
    }
}
