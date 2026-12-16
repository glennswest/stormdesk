//! stormdesk session manager (specs/session.md).
//! Status: start order and environment (SESS-002/003) with direct supervision. systemd user units,
//! XDG autostart and the logout flow (SESS-004) are E3 work.

use std::process::{Child, Command};

/// SESS-002: start order. The compositor launches the shell itself (COMP-009).
pub const START_ORDER: &[&str] = &[
    "stormdesk-settingsd",
    "stormdesk-compositor",
    "stormdesk-notifyd",
];

/// SESS-003: variables exported to every child and to the activation environment.
pub fn session_env() -> Vec<(&'static str, &'static str)> {
    vec![
        ("XDG_CURRENT_DESKTOP", "stormdesk"),
        ("XDG_SESSION_DESKTOP", "stormdesk"),
        ("XDG_SESSION_TYPE", "wayland"),
    ]
}

fn spawn(bin: &str) -> anyhow::Result<Child> {
    let mut cmd = Command::new(bin);
    cmd.envs(session_env());
    Ok(cmd.spawn()?)
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut children = Vec::new();
    for bin in START_ORDER {
        tracing::info!(bin, "starting");
        children.push((*bin, spawn(bin)?));
    }
    // The session lives as long as the compositor.
    if let Some((_, c)) = children
        .iter_mut()
        .find(|(b, _)| *b == "stormdesk-compositor")
    {
        let status = c.wait()?;
        tracing::info!(?status, "compositor exited; ending session");
    }
    // SESS-004 reverse-order shutdown.
    for (bin, mut c) in children.into_iter().rev() {
        tracing::info!(bin, "stopping");
        let _ = c.kill();
        let _ = c.wait();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settingsd_before_compositor() {
        let pos = |n| START_ORDER.iter().position(|b| *b == n).unwrap();
        assert!(pos("stormdesk-settingsd") < pos("stormdesk-compositor"));
    }

    #[test]
    fn sess_003_env() {
        assert!(session_env().contains(&("XDG_CURRENT_DESKTOP", "stormdesk")));
    }
}
