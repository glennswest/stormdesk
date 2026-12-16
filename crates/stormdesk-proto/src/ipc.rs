//! Shell ↔ compositor messages, framed as a little-endian u32 length followed by a postcard body.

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

#[cfg(test)]
mod tests {
    use super::*;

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
