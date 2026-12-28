//! The boot screen and the log (specs/boot.md): the program's other two windows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use anyhow::Result;
use slint::{ComponentHandle as _, ModelRc, SharedString, Timer, TimerMode, VecModel};
use stormdesk_proto::login::{GreeterRequest, LOGIN_TAB, LogLine, LoginReply, Progress, Stage};

use crate::lines::{LEVELS, Lines};
use crate::link::{Login, Terminals};
use crate::ui::{BootWindow, LogRow, LogWindow, Product, StageRow};

/// BOOT-002: between two looks at the stages, and at the log.
const LOOK: Duration = Duration::from_millis(250);
/// The last tick is seen before the login shows.
const SEEN: Duration = Duration::from_millis(600);

type Answer = Rc<dyn Fn(LoginReply)>;

thread_local! {
    /// What the daemon's answers go to.
    static ANSWER: RefCell<Option<Answer>> = const { RefCell::new(None) };
}

/// Ask for what `request` says every [`LOOK`], one question at a time.
fn ask_again(
    login: Login,
    request: impl Fn() -> GreeterRequest + 'static,
    answer: impl Fn(LoginReply) + 'static,
) -> Result<Timer> {
    let waiting = Rc::new(Cell::new(false));
    let answered = Rc::clone(&waiting);
    ANSWER.set(Some(Rc::new(move |reply| {
        // After a failure nothing more comes: what shows stays, and the daemon starts anew.
        answered.set(matches!(reply, LoginReply::Failed { .. }));
        answer(reply);
    })));
    let ask = login.in_background(|reply| {
        // An error means the window is gone.
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(answer) = ANSWER.with_borrow(Clone::clone) {
                answer(reply);
            }
        });
    })?;
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, LOOK, move || {
        if !waiting.replace(true) && ask.send(request()).is_err() {
            let _ = slint::quit_event_loop();
        }
    });
    Ok(timer)
}

fn row(stage: &Stage) -> StageRow {
    // The first letter as a sentence has it.
    let mut reason = stage.reason.chars();
    let reason: String = reason
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(reason)
        .collect();
    StageRow {
        name: stage.name.as_str().into(),
        progress: match stage.progress {
            Progress::Waiting => 0,
            Progress::Working => 1,
            Progress::Done => 2,
            Progress::Failed => 3,
        },
        reason: reason.into(),
    }
}

/// How much of the progress bar is full.
fn part(stages: &[Stage]) -> f32 {
    let done: f32 = stages
        .iter()
        .map(|s| match s.progress {
            Progress::Waiting => 0.0,
            Progress::Working => 0.5,
            Progress::Done | Progress::Failed => 1.0,
        })
        .sum();
    done / stages.len().max(1) as f32
}

fn failed(stages: &[Stage]) -> bool {
    stages.iter().any(|s| s.progress == Progress::Failed)
}

/// The boot screen's window.
pub struct BootView {
    window: BootWindow,
    rows: Rc<VecModel<StageRow>>,
    stages: RefCell<Vec<Stage>>,
}

impl std::fmt::Debug for BootView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootView")
            .field("stages", &self.stages)
            .finish_non_exhaustive()
    }
}

impl BootView {
    pub fn new() -> Result<Self, slint::PlatformError> {
        let window = BootWindow::new()?;
        stormdesk_platform::show_os!(&window, Product);
        let rows = Rc::new(VecModel::<StageRow>::default());
        window.set_stages(ModelRc::from(Rc::clone(&rows)));
        Ok(Self {
            window,
            rows,
            stages: RefCell::default(),
        })
    }

    /// There are no other tabs yet (BOOT-009).
    pub fn early(&self) {
        self.window.set_early(true);
    }

    pub fn show(&self) -> Result<(), slint::PlatformError> {
        self.window.show()
    }

    pub fn update(&self, stages: &[Stage], login_ready: bool) {
        if *self.stages.borrow() != stages {
            self.window.set_part(part(stages));
            self.window.set_failed(failed(stages));
            self.rows
                .set_vec(stages.iter().map(row).collect::<Vec<_>>());
            *self.stages.borrow_mut() = stages.to_vec();
        }
        self.window.set_login_ready(login_ready);
    }
}

/// Show the boot screen until the program is ended.
pub fn show_boot(mut login: Login, terminals: Terminals) -> Result<()> {
    let view = Rc::new(BootView::new()?);
    // The first picture has the stages (BOOT-010).
    if let LoginReply::Stages { stages, .. } = login.ask(&GreeterRequest::Stages)? {
        view.update(&stages, false);
    }
    // BOOT-004: whether the user went somewhere, or was brought to the login.
    let gone = Rc::new(Cell::new(false));
    let (to, left) = (terminals.clone(), Rc::clone(&gone));
    view.window.on_switch_to(move |tab| {
        left.set(true);
        to.go(tab);
    });
    let shown = Rc::clone(&view);
    let _timer = ask_again(
        login,
        || GreeterRequest::Stages,
        move |reply| {
            let LoginReply::Stages {
                stages,
                login_ready,
            } = reply
            else {
                return;
            };
            shown.update(&stages, login_ready);
            if login_ready && !failed(&stages) && !gone.replace(true) {
                let to = terminals.clone();
                Timer::single_shot(SEEN, move || to.go(i32::from(LOGIN_TAB)));
            }
        },
    )?;
    view.window.run()?;
    Ok(())
}

fn log_row(line: &LogLine) -> LogRow {
    LogRow {
        time: format!("{}.{:03}", line.time / 1000, line.time % 1000).into(),
        source: line.source.as_str().into(),
        text: line.text.as_str().into(),
        weight: match line.level {
            0..=3 => 0,
            4 => 1,
            _ => 2,
        },
    }
}

/// Show the log until the program is ended.
pub fn show_log(login: Login, terminals: Terminals) -> Result<()> {
    let window = LogWindow::new()?;
    let names: Vec<SharedString> = LEVELS.iter().map(|(name, _)| (*name).into()).collect();
    window.set_levels(ModelRc::new(VecModel::from(names)));
    window.on_switch_to(move |tab| terminals.go(tab));
    let model = Rc::new(VecModel::<LogRow>::default());
    window.set_rows(ModelRc::from(Rc::clone(&model)));
    let lines = Rc::new(RefCell::new(Lines::default()));
    let (weak, of) = (window.as_weak(), Rc::clone(&lines));
    let show = Rc::new(move || {
        if let Some(w) = weak.upgrade() {
            let lines = of.borrow();
            model.set_vec(lines.shown().into_iter().map(log_row).collect::<Vec<_>>());
            w.set_below(i32::try_from(lines.below()).unwrap_or(i32::MAX));
        }
    });
    let (weak, of, again) = (window.as_weak(), Rc::clone(&lines), Rc::clone(&show));
    let choose = move || {
        if let Some(w) = weak.upgrade() {
            let level = usize::try_from(w.get_level())
                .ok()
                .and_then(|i| LEVELS.get(i))
                .map_or(7, |l| l.1);
            let room = usize::try_from(w.get_room()).unwrap_or(1);
            of.borrow_mut().choose(level, &w.get_search(), room);
            again();
        }
    };
    choose();
    window.on_changed_view(choose);
    let (of, again) = (Rc::clone(&lines), Rc::clone(&show));
    window.on_scroll(move |by| {
        of.borrow_mut().scroll(by as isize);
        again();
    });
    let (of, again) = (Rc::clone(&lines), Rc::clone(&show));
    window.on_to_end(move |newest| {
        let by = if newest { isize::MIN } else { isize::MAX };
        of.borrow_mut().scroll(by);
        again();
    });
    let next = Rc::new(Cell::new(0));
    let from = Rc::clone(&next);
    let _timer = ask_again(
        login,
        move || GreeterRequest::Log { from: from.get() },
        move |reply| {
            if let LoginReply::Log {
                lines: new,
                next: n,
            } = reply
            {
                next.set(n);
                if !new.is_empty() {
                    lines.borrow_mut().add(new);
                    show();
                }
            }
        },
    )?;
    window.invoke_start();
    window.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(progress: Progress, reason: &str) -> Stage {
        Stage {
            name: "Network".into(),
            progress,
            reason: reason.into(),
        }
    }

    #[test]
    fn what_the_boot_screen_shows() {
        let stages = [
            stage(Progress::Done, ""),
            stage(Progress::Working, ""),
            stage(Progress::Waiting, ""),
            stage(Progress::Failed, "no DHCP answer on eth0"),
        ];
        assert_eq!(part(&stages), 0.625);
        assert_eq!(part(&[]), 0.0);
        assert!(failed(&stages) && !failed(&stages[..3]));
        let r = row(&stages[3]);
        assert_eq!(
            (r.progress, r.reason.as_str()),
            (3, "No DHCP answer on eth0")
        );
    }

    #[test]
    fn a_log_line_shows_its_time() {
        let r = log_row(&LogLine {
            time: 12_034,
            level: 4,
            source: "kernel".into(),
            text: "x".into(),
        });
        assert_eq!((r.time.as_str(), r.weight), ("12.034", 1));
    }
}
