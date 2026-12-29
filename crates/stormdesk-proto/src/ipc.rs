//! Shell ↔ compositor messages, framed as a little-endian u32 length followed by a postcard body.
//!
//! The shell opens with `Hello { proto_version }`; the compositor answers
//! `Welcome { proto_version }` with its own version and closes the connection when they differ or
//! when the first message is not `Hello` (ADR-0006).

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

/// Stable identifier the compositor assigns to a toplevel window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WindowId(pub u64);

/// Workspace index, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnapTarget {
    LeftHalf,
    RightHalf,
    Maximize,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// What the machine does once a session has ended (SESS-005). The compositor, and the session after
/// it, end with [`exit_code`](Self::exit_code), by which `stormdesk-login` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum After {
    /// The login is back.
    #[default]
    LogIn,
    Restart,
    ShutDown,
}

impl After {
    pub fn exit_code(self) -> u8 {
        match self {
            Self::LogIn => 0,
            Self::Restart => 80,
            Self::ShutDown => 81,
        }
    }

    /// What a program that ended with `code` asks for. Any other end leads to the login.
    pub fn from_exit_code(code: Option<i32>) -> Self {
        [Self::Restart, Self::ShutDown]
            .into_iter()
            .find(|a| code == Some(i32::from(a.exit_code())))
            .unwrap_or_default()
    }
}

/// Messages sent by the shell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ShellToCompositor {
    Hello {
        proto_version: u32,
    },
    SwitcherSelect {
        window: WindowId,
    },
    SwitcherCancel,
    SwitchWorkspace {
        workspace: WorkspaceId,
    },
    MoveWindowToWorkspace {
        window: WindowId,
        workspace: WorkspaceId,
    },
    Snap {
        window: WindowId,
        target: SnapTarget,
    },
    ShowOverview,
    ShowWindowSpread,
    /// The window list (WLIST-003, WLIST-005): restore if minimized, raise and focus.
    ActivateWindow {
        window: WindowId,
    },
    MinimizeWindow {
        window: WindowId,
    },
    /// Ask the window's client to close it.
    CloseWindow {
        window: WindowId,
    },
    /// COMP-005: the user is starting a program; answered with [`CompositorToShell::LaunchToken`].
    RequestLaunchToken,
    /// SESS-004: ask every window to close, and end the session once they have. With `force`,
    /// end it now. `after` is what the machine does then (SESS-005).
    LogOut {
        force: bool,
        after: After,
    },
    /// SESS-004: the user stays; windows that closed stay closed.
    CancelLogOut,
    /// LOGIN-011: use this XKB layout, for the greeter.
    SetKeyboardLayout {
        layout: String,
    },
    /// COMP-024: draw title bars and background dark, or light.
    SetColorScheme {
        dark: bool,
    },
    /// THEME-007: draw title bars in high contrast.
    SetHighContrast {
        on: bool,
    },
    /// THEME-013: the font family of title bars; empty for the theme's.
    SetFont {
        family: String,
    },
    /// COMP-013: whether windows and menus come and go at once, without fading.
    SetReduceMotion {
        on: bool,
    },
    /// BOOT-001: go to this virtual terminal, if the compositor's own is shown.
    SwitchTerminal {
        terminal: u8,
    },
    /// THEME-011: draw named cursors this large, in logical pixels.
    SetCursorSize {
        size: u16,
    },
    /// COMP-026: how mice and touchpads behave.
    SetPointing(Pointing),
    /// THEME-012: how large the text of title bars is, in hundredths of the usual.
    SetTextSize {
        percent: u16,
    },
}

/// How mice and touchpads behave (COMP-026).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pointing {
    /// How far a mouse moves the pointer, in hundredths of the usual.
    pub mouse_speed: u16,
    /// A mouse that is swept moves the pointer further than one that is moved with care.
    pub mouse_acceleration: bool,
    /// A mouse's left and right buttons are exchanged.
    pub left_handed: bool,
    /// How far a finger on a touchpad moves the pointer, in hundredths of the usual.
    pub touchpad_speed: u16,
    /// A touch of a touchpad clicks.
    pub tap_to_click: bool,
    /// The content goes where two fingers go, as if they held it.
    pub natural_scroll: bool,
    /// Fingers that land on a touchpad while the user types do nothing.
    pub ignore_while_typing: bool,
    /// Ctrl, pressed and let go alone, shows where the pointer is.
    pub find_with_ctrl: bool,
}

impl Default for Pointing {
    fn default() -> Self {
        Self {
            mouse_speed: 100,
            mouse_acceleration: true,
            left_handed: false,
            touchpad_speed: 100,
            tap_to_click: true,
            natural_scroll: false,
            ignore_while_typing: true,
            find_with_ctrl: false,
        }
    }
}

/// A toplevel as the shell's window list sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellWindow {
    pub id: WindowId,
    pub app_id: String,
    pub title: String,
    pub minimized: bool,
    /// WLIST-006: it asked for attention and has not had focus since.
    pub urgent: bool,
}

/// Messages sent by the compositor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CompositorToShell {
    Welcome {
        proto_version: u32,
    },
    /// SWITCH-007: compositor owns the key grab; shell renders.
    SwitcherOpen {
        windows_mru: Vec<WindowId>,
        selected: usize,
    },
    SwitcherMove {
        selected: usize,
    },
    SwitcherClose,
    WorkspaceChanged {
        current: WorkspaceId,
        count: u16,
    },
    HotCorner {
        action: HotCornerAction,
    },
    /// Every toplevel, in the order they opened, and the focused one. Sent after the handshake
    /// and again whenever any of it changes.
    Windows {
        windows: Vec<ShellWindow>,
        focused: Option<WindowId>,
    },
    /// An xdg-activation token for the program being started: its first window takes focus.
    LaunchToken {
        token: String,
    },
    /// SESS-004: these windows are still open 10 s after they were asked to close.
    LogOutBlocked {
        windows: Vec<WindowId>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotCornerAction {
    Overview,
    WindowSpread,
    ShowDesktop,
    OpenMenu,
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("codec: {0}")]
    Codec(#[from] postcard::Error),
    #[error("frame of {0} bytes exceeds limit")]
    TooLarge(usize),
}

/// Frames larger than this are rejected to bound memory use from a misbehaving peer.
pub const MAX_FRAME: usize = 1 << 20;

pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> Result<(), FrameError> {
    let body = postcard::to_stdvec(msg)?;
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge(body.len()));
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge(body.len()))?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&body)?;
    Ok(())
}

pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(r: &mut R) -> Result<T, FrameError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(postcard::from_bytes(&body)?)
}

/// Take one complete frame off the front of `buf`, for readers that collect bytes as they arrive
/// (a non-blocking socket). `Ok(None)` means the frame is not all there yet.
pub fn take_frame<T: for<'de> Deserialize<'de>>(
    buf: &mut Vec<u8>,
) -> Result<Option<T>, FrameError> {
    let Some(len) = buf.get(..4) else {
        return Ok(None);
    };
    let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    let Some(body) = buf.get(4..4 + len) else {
        return Ok(None);
    };
    let msg = postcard::from_bytes(body)?;
    buf.drain(..4 + len);
    Ok(Some(msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_frame_waits_for_whole_frames() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &ShellToCompositor::Hello { proto_version: 1 }).unwrap();
        write_frame(&mut wire, &ShellToCompositor::SwitcherCancel).unwrap();
        let mut buf = Vec::new();
        let mut got = Vec::new();
        for b in wire {
            buf.push(b);
            while let Some(m) = take_frame::<ShellToCompositor>(&mut buf).unwrap() {
                got.push(m);
            }
        }
        assert_eq!(
            got,
            [
                ShellToCompositor::Hello { proto_version: 1 },
                ShellToCompositor::SwitcherCancel
            ]
        );
        assert!(buf.is_empty());
        let mut big = ((MAX_FRAME as u32) + 1).to_le_bytes().to_vec();
        assert!(matches!(
            take_frame::<ShellToCompositor>(&mut big),
            Err(FrameError::TooLarge(_))
        ));
    }

    /// SESS-005: only the two codes end the machine, not a crash or a signal.
    #[test]
    fn what_follows_a_session() {
        for after in [After::LogIn, After::Restart, After::ShutDown] {
            assert_eq!(After::from_exit_code(Some(after.exit_code().into())), after);
        }
        for code in [None, Some(1), Some(101), Some(-1)] {
            assert_eq!(After::from_exit_code(code), After::LogIn);
        }
    }

    #[test]
    fn frame_round_trip() {
        let msg = CompositorToShell::SwitcherOpen {
            windows_mru: vec![WindowId(3), WindowId(1)],
            selected: 1,
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).unwrap();
        let back: CompositorToShell = read_frame(&mut buf.as_slice()).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn oversized_frame_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&((MAX_FRAME as u32) + 1).to_le_bytes());
        let r: Result<CompositorToShell, _> = read_frame(&mut buf.as_slice());
        assert!(matches!(r, Err(FrameError::TooLarge(_))));
    }
}
