//! stormdesk settings app: the pages (SET-001), the schema's keys with their defaults
//! (SET-002), and the Displays page (SET-006), which arranges the monitors through the
//! compositor's output management and saves the arrangement for the compositor to use.

mod ui {
    // Generated from ui/settings.slint by build.rs.
    #![allow(
        clippy::all,
        clippy::unwrap_used,
        clippy::expect_used,
        missing_debug_implementations
    )]
    slint::include_modules!();
}
use ui::*;

mod command;
mod displays_page;
mod firewall_page;
mod fonts;
mod monitors;
mod outputs;
mod time_page;
mod users_page;

use std::path::PathBuf;

use anyhow::Context as _;
use slint::{ComponentHandle as _, Model as _, ModelRc, SharedString, VecModel};
use stormdesk_platform::settings::{Values, spawn_follower, spawn_store};
use stormdesk_proto::displays;
use stormdesk_proto::settings::{
    FONT, HIGH_CONTRAST, KEYS, Key, Kind, TERMINAL_FONT, TERMINAL_TEXT_SIZE, TEXT_SIZE, Value, key,
    pointer_size, text_size,
};
use tracing::warn;

const PAGES: &[&str] = &[
    "Appearance",
    "Panel",
    "Displays",
    "Mouse & Touchpad",
    "Users",
    "Accessibility",
    "Date & Time",
    "Firewall",
    "About",
];

/// What the usual font is called.
const USUAL: &str = "Default";

/// The page the settings of `id` are on.
fn page_of(id: &str) -> &'static str {
    match id.split('.').next() {
        _ if id == "appearance.pointer-size" => "Mouse & Touchpad",
        Some("mouse" | "touchpad") => "Mouse & Touchpad",
        Some("panel" | "window-list") => "Panel",
        Some("clock") => "Date & Time",
        _ => "Appearance",
    }
}

/// The values a page offers for a key (SET-009). A number is offered in steps of 8, with the one in
/// use where it is another.
fn choices(k: &Key, now: &Value) -> Vec<Value> {
    match &k.kind {
        Kind::Bool => vec![Value::Bool(false), Value::Bool(true)],
        Kind::Choice(all) => all.iter().map(|c| Value::Str((*c).into())).collect(),
        Kind::Int { min, max } => {
            let mut all: Vec<i64> = (*min..=*max).step_by(8).collect();
            if let Value::Int(now) = now {
                all.push(*now);
            }
            all.sort_unstable();
            all.dedup();
            all.into_iter().map(Value::Int).collect()
        }
        // The usual one first, and the one in use where it is not installed.
        Kind::Str => {
            let installed = match k.id {
                FONT => fonts::families().all.as_slice(),
                TERMINAL_FONT => fonts::families().monospace.as_slice(),
                _ => &[],
            };
            let mut all = vec![(k.default)()];
            all.extend(installed.iter().cloned().map(Value::Str));
            if !all.contains(now) {
                all.push(now.clone());
            }
            all
        }
    }
}

/// How a value of `k` is written on a page: `bottom` is "Bottom", but a font has its own name.
fn show(k: &Key, v: &Value) -> SharedString {
    match v {
        Value::Str(s) if matches!(k.kind, Kind::Str) => {
            if s.is_empty() { USUAL } else { s.as_str() }.into()
        }
        Value::Bool(b) => if *b { "On" } else { "Off" }.into(),
        Value::Int(i) => i.to_string().into(),
        Value::Str(s) => {
            let mut c = s.chars();
            let first = c.next().map(|c| c.to_uppercase().to_string());
            (first.unwrap_or_default() + c.as_str()).into()
        }
    }
}

/// The row of `k`, whose value is `now`.
fn row(k: &Key, now: &Value) -> KeyRow {
    let all = choices(k, now);
    KeyRow {
        id: k.id.into(),
        description: k.description.into(),
        page: page_of(k.id).into(),
        index: all
            .iter()
            .position(|c| c == now)
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1),
        choices: ModelRc::new(VecModel::from_iter(all.iter().map(|v| show(k, v)))),
    }
}

/// A switch on the Accessibility page (SET-013): what it says, its key, and the values that it stores.
struct Ease {
    label: &'static str,
    id: &'static str,
    on: &'static str,
    off: &'static str,
}

const EASES: &[Ease] = &[
    Ease {
        label: "High contrast",
        id: HIGH_CONTRAST,
        on: "true",
        off: "false",
    },
    Ease {
        label: "Large text",
        id: TEXT_SIZE,
        on: "larger",
        off: "normal",
    },
    Ease {
        label: "Large pointer",
        id: "appearance.pointer-size",
        on: "large",
        off: "medium",
    },
    Ease {
        label: "Ctrl shows the pointer",
        id: "mouse.find-with-ctrl",
        on: "true",
        off: "false",
    },
    Ease {
        label: "Reduce motion",
        id: "appearance.reduce-motion",
        on: "true",
        off: "false",
    },
];

impl Ease {
    /// Whether its key's value `raw` is on: any size above the usual is large.
    fn is_on(&self, raw: &str) -> bool {
        match self.id {
            TEXT_SIZE => text_size(raw) > text_size(self.off),
            "appearance.pointer-size" => pointer_size(raw) > pointer_size(self.off),
            _ => raw == self.on,
        }
    }
}

/// The settings window with its pages and keys.
fn build(dark: bool) -> Result<SettingsWindow, slint::PlatformError> {
    let w = SettingsWindow::new()?;
    w.set_dark(dark);
    stormdesk_platform::show_os!(&w, Product);
    let pages: Vec<SharedString> = PAGES.iter().map(|p| (*p).into()).collect();
    w.set_pages(ModelRc::from(std::rc::Rc::new(VecModel::from(pages))));
    // The scheme has buttons of its own.
    let rows: Vec<KeyRow> = KEYS
        .iter()
        .filter(|k| k.id != COLOR_SCHEME)
        .map(|k| row(k, &(k.default)()))
        .collect();
    w.set_keys(ModelRc::from(std::rc::Rc::new(VecModel::from(rows))));
    let eases = EASES.iter().map(|e| EaseRow {
        label: e.label.into(),
        on: key(e.id).is_some_and(|k| e.is_on(&(k.default)().to_string())),
    });
    w.set_eases(ModelRc::new(VecModel::from_iter(eases)));
    w.set_version(env!("CARGO_PKG_VERSION").into());
    let licences: Vec<Licence> = stormdesk_theme::third_party()
        .map(|t| Licence {
            name: t.name.into(),
            version: t.version.into(),
            licence: t.licence.into(),
        })
        .collect();
    w.set_licences(ModelRc::new(VecModel::from(licences)));
    Ok(w)
}

/// The light or dark scheme's key.
const COLOR_SCHEME: &str = "appearance.color-scheme";

/// The keys the window follows: all of the schema's a page shows.
const FOLLOWED: &[&str] = &[
    COLOR_SCHEME,
    "appearance.reduce-motion",
    TEXT_SIZE,
    TERMINAL_TEXT_SIZE,
    HIGH_CONTRAST,
    FONT,
    TERMINAL_FONT,
    "appearance.pointer-size",
    "mouse.speed",
    "mouse.acceleration",
    "mouse.left-handed",
    "mouse.find-with-ctrl",
    "touchpad.speed",
    "touchpad.tap-to-click",
    "touchpad.natural-scroll",
    "touchpad.ignore-while-typing",
    "panel.height",
    "panel.edge",
    "clock.hours",
    "window-list.all-workspaces",
];

/// Show the values settingsd has (SET-008).
fn show_values(w: &SettingsWindow, values: &Values) {
    let rows = w.get_keys();
    let eases = w.get_eases();
    for (id, raw) in values {
        let Some((k, value)) = key(id).and_then(|k| Some((k, k.parse(raw)?))) else {
            continue;
        };
        w.set_appearance_status(SharedString::default());
        if id == COLOR_SCHEME {
            w.set_dark(raw == "dark");
        }
        if id == HIGH_CONTRAST {
            w.global::<Tokens>().set_contrast(raw == "true");
        }
        for (i, e) in EASES.iter().enumerate().filter(|(_, e)| e.id == id) {
            eases.set_row_data(
                i,
                EaseRow {
                    label: e.label.into(),
                    on: e.is_on(raw),
                },
            );
        }
        if id == FONT {
            w.global::<Tokens>().set_font(raw.into());
        }
        if id == TEXT_SIZE {
            w.global::<Tokens>()
                .set_text_scale(f32::from(text_size(raw)) / 100.0);
        }
        if let Some(i) = rows.iter().position(|r| r.id == id.as_str()) {
            rows.set_row_data(i, row(k, &value));
        }
    }
}

/// Store `value` for `id`; the page says so where that fails.
fn change(weak: &slint::Weak<SettingsWindow>, id: &'static str, value: String) {
    let weak = weak.clone();
    let failed = move |why: String| {
        // An error means the window is gone.
        let _ = weak.upgrade_in_event_loop(move |w| {
            w.set_appearance_status(format!("Not changed: {why}").into());
            w.set_failures(w.get_failures().wrapping_add(1));
        });
    };
    if let Err(e) = spawn_store(id, value, failed) {
        warn!(%e, "no thread to store a setting");
    }
}

/// The key of row `r` and the value of its choice `i`.
fn chosen(w: &SettingsWindow, r: i32, i: i32) -> Option<(&'static str, String)> {
    let row = w.get_keys().row_data(usize::try_from(r).ok()?)?;
    let k = key(&row.id)?;
    let label = row.choices.row_data(usize::try_from(i).ok()?)?;
    // As shown, so that a number not in steps of 8 is still offered at its place.
    let value = match k.kind {
        Kind::Bool => (label == "On").to_string(),
        Kind::Str if label == USUAL => String::new(),
        Kind::Str => label.into(),
        _ => label.to_lowercase(),
    };
    k.parse(&value)?;
    Some((k.id, value))
}

/// Follow settingsd, and store what is chosen on the pages (SET-008, SET-009).
fn connect_settings(w: &SettingsWindow) -> std::io::Result<()> {
    let weak = w.as_weak();
    w.on_scheme_chosen(move |dark| {
        let value = if dark { "dark" } else { "light" };
        change(&weak, COLOR_SCHEME, value.into());
    });
    let weak = w.as_weak();
    w.on_eased(move |i, on| {
        if let Some(e) = usize::try_from(i).ok().and_then(|i| EASES.get(i)) {
            change(&weak, e.id, if on { e.on } else { e.off }.into());
        }
    });
    let weak = w.as_weak();
    w.on_value_chosen(move |r, i| {
        if let Some((id, value)) = weak.upgrade().and_then(|w| chosen(&w, r, i)) {
            change(&weak, id, value);
        }
    });
    let weak = w.as_weak();
    spawn_follower(FOLLOWED, move |values| {
        weak.upgrade_in_event_loop(move |w| show_values(&w, &values))
            .is_ok()
    })
}

/// The windows' xdg-shell app id.
const APP_ID: &str = "stormdesk-settings";

/// The user's configuration directory: `$XDG_CONFIG_HOME`, else `~/.config`.
fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// The Displays page on its own connection to the compositor, if the compositor offers output
/// management; without it the page shows no monitors.
fn displays_page(
    w: &SettingsWindow,
    conn: wayland_client::Connection,
    files: displays_page::Files,
) -> Option<displays_page::DisplaysPage> {
    match outputs::spawn(conn) {
        Ok(link) => Some(displays_page::attach(w, link, files)),
        Err(e) => {
            warn!(%e, "the Displays page has no monitors");
            w.set_displays_status(SharedString::from(e.to_string()));
            None
        }
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let files = displays_page::Files {
        user: config_home().map(|c| displays::user_file(&c)),
        admin: PathBuf::from(displays::ADMIN_FILE),
        revert_after: stormdesk_model::displays::REVERT_AFTER,
    };
    // What a script reads has no log in it.
    if let Some(command) = command::Command::parse(&args)? {
        print!("{}", command.run(&files)?);
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    // The settings app runs on a Wayland compositor; there is no X11 path (ADR-0009).
    let _quit = stormdesk_platform::install_from_env(APP_ID)
        .context("stormdesk-settings needs a Wayland session")?;
    let w = build(args.iter().any(|a| a == "--dark"))?;
    connect_settings(&w).context("following the settings")?;
    users_page::attach(&w, users_page::System::default());
    firewall_page::attach(&w, firewall_page::System::default());
    let _time = time_page::attach(&w, stormdesk_time_page::service::SOCKET.into());
    // SET-015: the clock's calendar asks for a page.
    if let [first, page] = args.as_slice()
        && first == "--page"
        && let Some(i) = PAGES.iter().position(|p| p.eq_ignore_ascii_case(page))
    {
        w.set_current_page(i32::try_from(i).unwrap_or(-1));
    }
    let conn = wayland_client::Connection::connect_to_env()
        .context("stormdesk-settings needs a Wayland session")?;
    let _displays = displays_page(&w, conn, files);
    w.run()?;
    Ok(())
}

/// How long the page waits in tests before reverting an arrangement nobody kept.
#[cfg(test)]
const TEST_REVERT_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(test)]
mod tests {
    //! The settings app on stormdesk-platform (#65, ADR-0009), against the headless compositor:
    //! it opens as a toplevel at its preferred size, draws, and a click on a tile opens its page;
    //! on the Displays page (SET-006) a monitor dragged and applied moves in the
    //! compositor, is reverted when not kept, and once kept is saved and used. Slint takes one
    //! platform per process, so one test covers it.

    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use slint::{Timer, TimerMode};
    use stormdesk_compositor::arrangement::{Monitor, Source};
    use stormdesk_compositor::decoration::TITLE_BAR;
    use stormdesk_compositor::headless::Headless;
    use stormdesk_compositor::policy::Rect;
    use stormdesk_proto::displays::{ArrangementFile, Screens};
    use wayland_client::Connection;

    use super::*;

    const BTN_LEFT: u32 = 0x110;
    /// How many scales the scale list offers.
    const SCALE_CHOICES: f32 = stormdesk_model::displays::SCALES.len() as f32;
    const LIMIT: Duration = Duration::from_secs(20);

    /// SET-013: what a switch stores is what it shows, and larger ones are on too.
    #[test]
    fn set_013_a_switch_shows_what_it_stores() {
        for e in EASES {
            assert!(e.is_on(e.on) && !e.is_on(e.off), "{}", e.label);
            let k = key(e.id).unwrap();
            assert!(
                k.parse(e.on).is_some() && k.parse(e.off).is_some(),
                "{}",
                e.label
            );
            assert!(!e.is_on(&(k.default)().to_string()), "{}", e.label);
            assert!(FOLLOWED.contains(&e.id), "{}", e.label);
        }
        assert!(EASES[1].is_on("largest") && EASES[2].is_on("huge"));
    }

    /// What the Displays page shows, as the test sees it.
    #[derive(Debug, Clone, PartialEq)]
    struct Snap {
        canvas: (f32, f32),
        /// Each monitor's box on the canvas: x, y, width, height.
        boxes: Vec<(f32, f32, f32, f32)>,
        confirming: bool,
        can_apply: bool,
        /// The Apply button's top left.
        apply: (f32, f32),
        /// The scale choice: top left, height, and the height of each choice in its list.
        scale: (f32, f32, f32, f32),
    }

    /// Buttons the test presses through their callbacks.
    #[derive(Debug, Clone, Copy)]
    enum Press {
        Keep,
        Primary,
        Screens(i32),
    }

    #[test]
    fn settings_on_the_platform() {
        let dir = std::env::temp_dir().join(format!("stormdesk-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let user_file = displays::user_file(&dir);
        let mut comp = Headless::new((1920, 1080)).unwrap();
        comp.state_mut().add_output(Monitor {
            connector: "DP-1".into(),
            make: "Maker".into(),
            model: "Model".into(),
            serial: "2".into(),
            modes: vec![(2560, 1440).into(), (1920, 1080).into()],
            scale: 1.0,
        });
        comp.watch_arrangements(
            Some(user_file.clone()),
            dir.join("admin.toml"),
            Duration::from_millis(100),
        )
        .unwrap();
        let stream = comp.connect().unwrap();
        let displays_stream = comp.connect().unwrap();
        let (pages_tx, pages) = channel();
        let (snaps_tx, snaps) = channel::<Snap>();
        let (press_tx, press_rx) = channel::<Press>();
        let (quit_tx, quit_rx) = channel();
        let files = displays_page::Files {
            user: Some(user_file.clone()),
            admin: dir.join("admin.toml"),
            revert_after: TEST_REVERT_AFTER,
        };
        let client = std::thread::spawn(move || {
            let conn = Connection::from_socket(stream).unwrap();
            quit_tx
                .send(stormdesk_platform::install(conn, APP_ID).unwrap())
                .unwrap();
            let w = build(false).unwrap();
            let page = displays_page(&w, Connection::from_socket(displays_stream).unwrap(), files);
            assert!(page.is_some(), "the compositor offers output management");
            // SET-008: every key that is shown is followed, and shows the value in use.
            assert!(KEYS.iter().all(|k| FOLLOWED.contains(&k.id)));
            let is = |id: &str, v: &str| vec![(id.to_owned(), v.to_owned())];
            show_values(&w, &is(COLOR_SCHEME, "dark"));
            show_values(&w, &is("panel.height", "48"));
            show_values(&w, &is("panel.height", "4800"));
            assert!(w.get_dark());
            // SET-009: a row offers its values with the one in use, and gives back what is chosen.
            let height = w.get_keys().iter().position(|r| r.id == "panel.height");
            let height = i32::try_from(height.unwrap()).unwrap();
            let shown = w.get_keys().row_data(height as usize).unwrap();
            let labels: Vec<_> = shown.choices.iter().collect();
            assert_eq!(labels, ["24", "32", "40", "48", "56", "64"]);
            assert_eq!((shown.index, shown.page.as_str()), (3, "Panel"));
            assert_eq!(chosen(&w, height, 1), Some(("panel.height", "32".into())));
            let edge = w.get_keys().iter().position(|r| r.id == "panel.edge");
            let edge = i32::try_from(edge.unwrap()).unwrap();
            let of_edge = w.get_keys().row_data(edge as usize).unwrap().choices;
            assert!(of_edge.iter().any(|c| c == "Bottom"));
            for i in 0..of_edge.row_count() {
                assert!(chosen(&w, edge, i32::try_from(i).unwrap()).is_some());
            }
            // COMP-026: every choice of every key can be stored.
            for (r, k) in w.get_keys().iter().enumerate() {
                for i in 0..k.choices.row_count() {
                    let (r, i) = (i32::try_from(r).unwrap(), i32::try_from(i).unwrap());
                    assert!(chosen(&w, r, i).is_some(), "{} {i}", k.id);
                }
            }
            // THEME-013: a font that is not installed is offered while it is in use, the usual one always.
            let font = w.get_keys().iter().position(|r| r.id == FONT).unwrap();
            show_values(&w, &is(FONT, "no such Font"));
            let shown = w.get_keys().row_data(font).unwrap();
            let last = shown.choices.row_count() - 1;
            assert_eq!(shown.index, i32::try_from(last).unwrap());
            let row = i32::try_from(font).unwrap();
            let is_font = |name: &str| Some((FONT, name.to_owned()));
            assert_eq!(chosen(&w, row, shown.index), is_font("no such Font"));
            assert_eq!(chosen(&w, row, 0), is_font(""));
            show_values(&w, &is(FONT, ""));
            show_values(&w, &is(COLOR_SCHEME, "light"));
            assert!(!w.get_dark());
            // Report the page and what the Displays page shows whenever they change; press
            // what the test asks.
            let weak = w.as_weak();
            let mut last = -2;
            let mut last_snap = None;
            let poll = Timer::default();
            poll.start(TimerMode::Repeated, Duration::from_millis(20), move || {
                let Some(w) = weak.upgrade() else {
                    return;
                };
                if w.get_current_page() != last {
                    last = w.get_current_page();
                    let _ = pages_tx.send(last);
                }
                for p in press_rx.try_iter() {
                    match p {
                        Press::Keep => w.invoke_keep_displays(),
                        Press::Primary => w.invoke_make_primary(),
                        Press::Screens(i) => w.invoke_screens_chosen(i),
                    }
                }
                let snap = Snap {
                    canvas: (w.get_canvas_x(), w.get_canvas_y()),
                    boxes: w
                        .get_monitors()
                        .iter()
                        .map(|m| (m.x, m.y, m.width, m.height))
                        .collect(),
                    confirming: w.get_confirming(),
                    can_apply: w.get_can_apply(),
                    apply: (w.get_apply_x(), w.get_apply_y()),
                    scale: (
                        w.get_scale_x(),
                        w.get_scale_y(),
                        w.get_scale_height(),
                        w.get_scale_item_height(),
                    ),
                };
                if last_snap.as_ref() != Some(&snap) {
                    last_snap = Some(snap.clone());
                    let _ = snaps_tx.send(snap);
                }
            });
            w.run().unwrap();
            drop(page);
        });
        let end = Instant::now() + LIMIT;
        let quit = loop {
            if let Ok(q) = quit_rx.try_recv() {
                break q;
            }
            assert!(
                Instant::now() < end && !client.is_finished(),
                "the platform installs"
            );
            comp.dispatch(Duration::from_millis(10)).unwrap();
        };

        let mapped = comp
            .run_until(LIMIT, |s| {
                s.windows().iter().any(|w| {
                    w.app_id.as_deref() == Some(APP_ID) && w.surface_size == Some((900, 600))
                })
            })
            .unwrap();
        assert!(
            mapped,
            "the window maps at 900x600: {:?}",
            comp.state().windows()
        );
        let w = comp
            .state()
            .windows()
            .into_iter()
            .find(|w| w.app_id.as_deref() == Some(APP_ID))
            .unwrap();
        assert_eq!(w.title.as_deref(), Some("Settings"), "the window's title");

        // The tiles are 168 by 120, 16 apart, from (24, 72) on: the second is "Panel". The compositor
        // draws the window's title bar above its content (COMP-003).
        assert!(w.decorated, "the compositor decorates the window");
        let wait_page = |comp: &mut Headless, want: i32| {
            let end = Instant::now() + LIMIT;
            loop {
                if pages.try_iter().any(|p| p == want) {
                    return;
                }
                assert!(Instant::now() < end, "the page becomes {want}");
                comp.dispatch(Duration::from_millis(10)).unwrap();
            }
        };
        wait_page(&mut comp, -1);
        let origin = (f64::from(w.geometry.x), f64::from(w.geometry.y + TITLE_BAR));
        let click = |comp: &mut Headless, at: (f64, f64), t: u32| {
            comp.state_mut().pointer_motion(at, t);
            comp.state_mut().pointer_button(BTN_LEFT, true, t + 1);
            comp.state_mut().pointer_button(BTN_LEFT, false, t + 2);
        };
        let tile = |i: f64| (origin.0 + 24.0 + 184.0 * i + 84.0, origin.1 + 132.0);
        click(&mut comp, tile(1.0), 10);
        wait_page(&mut comp, 1);
        // Back, with the button at the page's top left.
        click(&mut comp, (origin.0 + 50.0, origin.1 + 40.0), 20);
        wait_page(&mut comp, -1);

        // SET-006: the Displays page (the third tile) shows both monitors, side by side.
        click(&mut comp, tile(2.0), 40);
        wait_page(&mut comp, 2);
        let mut seen: Option<Snap> = None;
        let mut wait_snap = |comp: &mut Headless, what: &str, ok: &dyn Fn(&Snap) -> bool| {
            let end = Instant::now() + LIMIT;
            loop {
                for s in snaps.try_iter() {
                    seen = Some(s);
                }
                if let Some(s) = seen.as_ref().filter(|s| ok(s)) {
                    return s.clone();
                }
                assert!(Instant::now() < end, "{what}: {seen:?}");
                comp.dispatch(Duration::from_millis(10)).unwrap();
            }
        };
        let geometry = |comp: &Headless, name: &str| {
            comp.state()
                .outputs()
                .into_iter()
                .find(|o| o.name == name)
                .map(|o| (o.geometry, o.primary))
        };
        let wait_output = |comp: &mut Headless, want: (Rect, bool)| {
            let ok = comp
                .run_until(LIMIT, |s| {
                    s.outputs()
                        .iter()
                        .any(|o| o.name == "DP-1" && (o.geometry, o.primary) == want)
                })
                .unwrap();
            assert!(ok, "DP-1 is {want:?}: {:?}", comp.state().outputs());
        };
        let side_by_side = (Rect::new(1920, 0, 2560, 1440), false);
        assert_eq!(geometry(&comp, "DP-1"), Some(side_by_side));

        // Drag DP-1 by the middle of its box until its top left is under the first monitor's.
        let mut t = 100;
        let mut drag_below = |comp: &mut Headless, snap: &Snap| {
            let (a, b) = (snap.boxes[0], snap.boxes[1]);
            let from = (
                origin.0 + f64::from(snap.canvas.0 + b.0 + b.2 / 2.0),
                origin.1 + f64::from(snap.canvas.1 + b.1 + b.3 / 2.0),
            );
            let by = (f64::from(a.0 - b.0), f64::from(a.1 + a.3 - b.1));
            comp.state_mut().pointer_motion(from, t);
            comp.state_mut().pointer_button(BTN_LEFT, true, t + 1);
            comp.dispatch(Duration::from_millis(30)).unwrap();
            for step in 1..=10 {
                let k = f64::from(step) / 10.0;
                comp.state_mut()
                    .pointer_motion((from.0 + by.0 * k, from.1 + by.1 * k), t + 2 + step);
                comp.dispatch(Duration::from_millis(20)).unwrap();
            }
            comp.state_mut().pointer_button(BTN_LEFT, false, t + 20);
            t += 100;
        };
        let snap = wait_snap(&mut comp, "two monitors", &|s| s.boxes.len() == 2);
        drag_below(&mut comp, &snap);
        let below = wait_snap(&mut comp, "DP-1 below", &|s| s.can_apply);
        assert!(
            (below.boxes[1].1 - (below.boxes[0].1 + below.boxes[0].3)).abs() < 1.0,
            "{below:?}"
        );
        // The Apply button (THEME-003's widget), pressed with the pointer.
        let press_apply = |comp: &mut Headless, s: &Snap, t: u32| {
            let at = (
                origin.0 + f64::from(s.apply.0) + 20.0,
                origin.1 + f64::from(s.apply.1) + 10.0,
            );
            click(comp, at, t);
        };
        // Applied: the compositor moves it; not kept, it is put back when the time runs out.
        press_apply(&mut comp, &below, 1000);
        wait_output(&mut comp, (Rect::new(0, 1080, 2560, 1440), false));
        wait_snap(&mut comp, "the keep-or-revert dialog", &|s| s.confirming);
        wait_output(&mut comp, side_by_side);
        let back = wait_snap(&mut comp, "reverted", &|s| !s.confirming && !s.can_apply);
        assert_eq!(back.boxes, snap.boxes);
        assert!(!user_file.exists(), "nothing saved without keeping");

        // Again, at 200 % (chosen from the scale list with the pointer), made primary too, and
        // kept: saved for these monitors and used.
        drag_below(&mut comp, &back);
        let s = wait_snap(&mut comp, "DP-1 below again", &|s| s.can_apply);
        let (x, y, h, item) = s.scale;
        click(
            &mut comp,
            (
                origin.0 + f64::from(x) + 20.0,
                origin.1 + f64::from(y) + 10.0,
            ),
            2000,
        );
        comp.dispatch(Duration::from_millis(50)).unwrap();
        // The list opens under the choice, moved up if it would leave the window (600 px tall).
        let list_top = (y + h).min(600.0 - item * SCALE_CHOICES);
        let two_hundred = list_top + item * 4.0 + item / 2.0;
        click(
            &mut comp,
            (
                origin.0 + f64::from(x) + 20.0,
                origin.1 + f64::from(two_hundred),
            ),
            2010,
        );
        let s = wait_snap(&mut comp, "DP-1 at 200 %", &|s| {
            s.boxes.len() == 2 && s.boxes[1].2 < s.boxes[0].2 && s.can_apply
        });
        press_tx.send(Press::Primary).unwrap();
        press_apply(&mut comp, &s, 2100);
        wait_snap(&mut comp, "the dialog again", &|s| s.confirming);
        press_tx.send(Press::Keep).unwrap();
        wait_output(&mut comp, (Rect::new(0, 1080, 1280, 720), true));
        wait_snap(&mut comp, "kept", &|s| !s.confirming && !s.can_apply);
        let saved = ArrangementFile::parse(&std::fs::read_to_string(&user_file).unwrap()).unwrap();
        let dp1 = saved.arrangement[0]
            .monitor
            .iter()
            .find(|p| p.identity.as_deref() == Some("Maker Model 2"))
            .unwrap();
        assert_eq!(
            (dp1.x, dp1.y, dp1.primary, dp1.scale),
            (0, 1080, true, Some(2.0)),
            "{saved:?}"
        );
        assert_eq!(comp.state().arrangement_source(), Source::User);
        // Past the countdown, it stays.
        comp.run_until(TEST_REVERT_AFTER + Duration::from_millis(500), |_| false)
            .unwrap();
        assert_eq!(
            geometry(&comp, "DP-1"),
            Some((Rect::new(0, 1080, 1280, 720), true))
        );

        // SET-006-c: the second choice mirrors: one monitor on the page. Not kept, both are back as they
        // were; kept, it stays and is saved.
        press_tx.send(Press::Screens(1)).unwrap();
        wait_snap(&mut comp, "mirrored", &|s| {
            s.confirming && s.boxes.len() == 1
        });
        assert_eq!(comp.state().screens(), Screens::Mirror);
        wait_snap(&mut comp, "both again", &|s| {
            !s.confirming && s.boxes.len() == 2
        });
        assert_eq!(
            geometry(&comp, "DP-1"),
            Some((Rect::new(0, 1080, 1280, 720), true))
        );
        press_tx.send(Press::Screens(1)).unwrap();
        wait_snap(&mut comp, "mirrored again", &|s| {
            s.confirming && s.boxes.len() == 1
        });
        press_tx.send(Press::Keep).unwrap();
        wait_snap(&mut comp, "kept too", &|s| !s.confirming);
        comp.run_until(TEST_REVERT_AFTER + Duration::from_millis(500), |_| false)
            .unwrap();
        assert_eq!(comp.state().screens(), Screens::Mirror);
        let saved = ArrangementFile::parse(&std::fs::read_to_string(&user_file).unwrap()).unwrap();
        assert_eq!(saved.screens[0].show, Screens::Mirror);
        assert_eq!(saved.arrangement.len(), 1, "the arrangement is still there");

        quit.quit();
        let end = Instant::now() + LIMIT;
        while !client.is_finished() {
            assert!(Instant::now() < end, "the app's event loop ends");
            comp.dispatch(Duration::from_millis(10)).unwrap();
        }
        client.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
