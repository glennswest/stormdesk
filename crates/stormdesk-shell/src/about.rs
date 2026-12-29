//! The About window (`stormdesk-shell --about`, opened from the panel's menu, MENU-012): the
//! Slint attribution ADR-0002 requires and the licences of the software in stormdesk.

use slint::{ComponentHandle as _, ModelRc, PlatformError, VecModel};

use crate::ui::{AboutWindow, Licence, Product, Tokens};

/// The window, on the current thread's Slint platform.
pub fn build(dark: bool) -> Result<AboutWindow, PlatformError> {
    let w = AboutWindow::new()?;
    w.set_dark(dark);
    stormdesk_platform::show_os!(&w, Product);
    w.set_version(env!("CARGO_PKG_VERSION").into());
    let licences: Vec<Licence> = stormdesk_theme::third_party()
        .map(|t| Licence {
            name: t.name.into(),
            version: t.version.into(),
            licence: t.licence.into(),
        })
        .collect();
    w.set_licences(ModelRc::new(VecModel::from(licences)));
    w.on_dismiss(|| {
        // An error means the event loop has ended already.
        let _ = slint::quit_event_loop();
    });
    Ok(w)
}

/// Show the window until it is closed, following the theme settings that arrive on `rx`.
pub fn run(
    dark: bool,
    rx: std::sync::mpsc::Receiver<crate::settings::ShellSettings>,
) -> Result<(), PlatformError> {
    let w = build(dark)?;
    let weak = w.as_weak();
    let follow = slint::Timer::default();
    follow.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(200),
        move || {
            if let (Some(s), Some(w)) = (rx.try_iter().last(), weak.upgrade()) {
                w.set_dark(s.dark);
                let tokens = w.global::<Tokens>();
                tokens.set_text_scale(f32::from(s.text_size) / 100.0);
                tokens.set_contrast(s.high_contrast);
                tokens.set_font(s.font.as_str().into());
            }
        },
    );
    w.run()
}
