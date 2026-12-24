//! BOOT-002: how far the boot is, from the file that init keeps.

use stormdesk_proto::login::{Progress, Stage};

pub const FILE: &str = "/run/boot-status";
/// Its name in `/run`.
pub const NAME: &str = "boot-status";
const DESKTOP: &str = "Desktop";
/// Every stage there is, in the order shown.
const NAMES: [&str; 5] = ["Hardware", "Storage", "Network", "System services", DESKTOP];

/// The stages in init's file. Lines that are not about one are left out.
pub fn read(text: &str) -> Vec<Stage> {
    let mut stages: Vec<Stage> = text.lines().filter_map(stage).collect();
    stages.sort_by_key(|s| NAMES.iter().position(|n| *n == s.name));
    stages.dedup_by(|a, b| a.name == b.name);
    stages
}

fn stage(line: &str) -> Option<Stage> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let field = |name: &str| value.get(name).and_then(|v| v.as_str());
    let name = field("stage").filter(|n| NAMES.contains(n))?;
    let progress = match field("state")? {
        "waiting" => Progress::Waiting,
        "working" => Progress::Working,
        "done" => Progress::Done,
        "failed" => Progress::Failed,
        _ => return None,
    };
    let reason = match progress {
        Progress::Failed => crate::log::plain(field("reason").unwrap_or_default()),
        _ => String::new(),
    };
    Some(Stage {
        name: name.into(),
        progress,
        reason,
    })
}

/// BOOT-005: whether everything before the desktop has come to an end, good or bad.
pub fn settled(stages: &[Stage]) -> bool {
    stages
        .iter()
        .filter(|s| s.name != DESKTOP)
        .all(|s| matches!(s.progress, Progress::Done | Progress::Failed))
}

/// The stages as they are shown: init does not know when a login can be shown, we do.
pub fn with_desktop(mut stages: Vec<Stage>, login_ready: bool) -> Vec<Stage> {
    if stages
        .iter()
        .any(|s| s.name == DESKTOP && s.progress == Progress::Failed)
    {
        return stages;
    }
    let progress = if login_ready {
        Progress::Done
    } else if settled(&stages) {
        Progress::Working
    } else {
        Progress::Waiting
    };
    stages.retain(|s| s.name != DESKTOP);
    stages.push(Stage {
        name: DESKTOP.into(),
        progress,
        reason: String::new(),
    });
    stages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(stage: &str, state: &str) -> String {
        format!("{{\"stage\":\"{stage}\",\"state\":\"{state}\",\"time\":5}}\n")
    }

    /// BOOT-002-a.
    #[test]
    fn boot_002_a_stages_in_their_order() {
        let text = line("Network", "working")
            + "not JSON\n"
            + &line("Plumbing", "done")
            + &line("Storage", "dreaming")
            + "{\"stage\":\"Hardware\",\"state\":\"failed\",\"reason\":\"no \\u001b[31mdisk\",\"time\":1}\n";
        let stages = read(&text);
        let names: Vec<&str> = stages.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Hardware", "Network"]);
        assert_eq!(stages[0].progress, Progress::Failed);
        assert_eq!(stages[0].reason, "no  [31mdisk");
        assert_eq!(stages[1].progress, Progress::Working);
    }

    /// BOOT-005-a.
    #[test]
    fn boot_005_a_when_the_login_starts() {
        let of = |network: &str| {
            read(
                &(line("Hardware", "done")
                    + &line("Network", network)
                    + &line("Desktop", "waiting")),
            )
        };
        assert!(settled(&of("done")) && settled(&of("failed")));
        assert!(!settled(&of("working")) && !settled(&of("waiting")));
        assert!(
            settled(&read("")),
            "init that reports nothing holds nothing up"
        );
    }

    #[test]
    fn the_desktop_is_done_when_the_login_is_ready() {
        let desktop = |text: &str, ready| {
            let stages = with_desktop(read(text), ready);
            assert_eq!(stages.iter().filter(|s| s.name == DESKTOP).count(), 1);
            stages.last().unwrap().progress
        };
        let (done, busy) = (line("Network", "done"), line("Network", "working"));
        assert_eq!(desktop(&busy, false), Progress::Waiting);
        assert_eq!(desktop(&done, false), Progress::Working);
        assert_eq!(desktop(&done, true), Progress::Done);
        let failed = line("Desktop", "failed");
        assert_eq!(desktop(&failed, true), Progress::Failed);
    }
}
