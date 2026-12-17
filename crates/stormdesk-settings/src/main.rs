//! stormdesk settings app. Status: page list (SET-001) and schema-driven key listing (SET-002) with
//! defaults; reading/writing through settingsd over D-Bus is E8 work.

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

use anyhow::Context as _;
use slint::{ModelRc, SharedString, VecModel};
use stormdesk_proto::settings::{KEYS, Value};

const PAGES: &[&str] = &[
    "Appearance",
    "Panel",
    "Displays",
    "Keyboard",
    "Mouse & Touchpad",
    "Shortcuts",
    "Sound",
    "Network",
    "Power",
    "Notifications",
    "Workspaces",
    "Windows",
    "Hot Corners",
    "Default Apps",
    "Users",
    "Extensions",
    "About",
];

fn show(v: &Value) -> String {
    match v {
        Value::Bool(b) => if *b { "On" } else { "Off" }.into(),
        Value::Int(i) => i.to_string(),
        Value::Str(s) => s.clone(),
    }
}

/// The settings window with its pages and keys.
fn build(dark: bool) -> Result<SettingsWindow, slint::PlatformError> {
    let w = SettingsWindow::new()?;
    w.set_dark(dark);
    let pages: Vec<SharedString> = PAGES.iter().map(|p| (*p).into()).collect();
    w.set_pages(ModelRc::from(std::rc::Rc::new(VecModel::from(pages))));
    let rows: Vec<KeyRow> = KEYS
        .iter()
        .map(|k| KeyRow {
            id: k.id.into(),
            description: k.description.into(),
            value: show(&(k.default)()).into(),
        })
        .collect();
    w.set_keys(ModelRc::from(std::rc::Rc::new(VecModel::from(rows))));
    Ok(w)
}

/// The windows' xdg-shell app id.
const APP_ID: &str = "stormdesk-settings";

fn main() -> anyhow::Result<()> {
    // The settings app runs on a Wayland compositor; there is no X11 path (ADR-0009).
    let _quit = stormdesk_platform::install_from_env(APP_ID)
        .context("stormdesk-settings needs a Wayland session")?;
    let w = build(std::env::args().any(|a| a == "--dark"))?;
    w.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    //! The settings app on stormdesk-platform (#65, ADR-0009), against the headless compositor:
    //! it opens as a toplevel at its preferred size, draws, and a click in the sidebar changes the
    //! page. Slint takes one platform per process, so one test covers it.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use slint::{ComponentHandle, Timer, TimerMode};
    use stormdesk_compositor::headless::Headless;
    use wayland_client::Connection;

    use super::*;

    const BTN_LEFT: u32 = 0x110;
    const LIMIT: Duration = Duration::from_secs(20);

    #[test]
    fn settings_on_the_platform() {
        let mut comp = Headless::new((1920, 1080)).unwrap();
        let stream = comp.connect().unwrap();
        let (pages_tx, pages) = channel();
        let (quit_tx, quit_rx) = channel();
        let client = std::thread::spawn(move || {
            let conn = Connection::from_socket(stream).unwrap();
            quit_tx
                .send(stormdesk_platform::install(conn, APP_ID).unwrap())
                .unwrap();
            let w = build(false).unwrap();
            // Report the page whenever it changes.
            let weak = w.as_weak();
            let mut last = -1;
            let poll = Timer::default();
            poll.start(TimerMode::Repeated, Duration::from_millis(20), move || {
                if let Some(w) = weak.upgrade()
                    && w.get_current_page() != last
                {
                    last = w.get_current_page();
                    let _ = pages_tx.send(last);
                }
            });
            w.run().unwrap();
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

        // The sidebar's rows are a panel height (40 px) tall: the second row is "Panel". Our
        // compositor draws no decorations, so the window has its own frame: a 4 px border and a
        // 24 px title bar above the content (#71).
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
        wait_page(&mut comp, 0);
        let row = (
            f64::from(w.geometry.x) + 4.0 + 100.0,
            f64::from(w.geometry.y) + 28.0 + 60.0,
        );
        comp.state_mut().pointer_motion(row, 10);
        comp.state_mut().pointer_button(BTN_LEFT, true, 20);
        comp.state_mut().pointer_button(BTN_LEFT, false, 30);
        wait_page(&mut comp, 1);

        quit.quit();
        let end = Instant::now() + LIMIT;
        while !client.is_finished() {
            assert!(Instant::now() < end, "the app's event loop ends");
            comp.dispatch(Duration::from_millis(10)).unwrap();
        }
        client.join().unwrap();
    }
}
