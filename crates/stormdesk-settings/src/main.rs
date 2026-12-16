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

fn main() -> anyhow::Result<()> {
    let w = SettingsWindow::new()?;
    w.set_dark(std::env::args().any(|a| a == "--dark"));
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
    w.run()?;
    Ok(())
}
