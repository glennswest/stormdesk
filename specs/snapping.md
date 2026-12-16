# Snapping and tiling — Spec

Prefix: SNAP · Phase: M2

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| SNAP-001 | MUST | M2 | Dragging a window so the pointer touches a screen edge shows a translucent preview; release snaps: left/right → half, top → maximize. |
| SNAP-002 | MUST | M2 | Pointer in a corner region (within 32 px of both edges) previews a quarter tile. |
| SNAP-003 | MUST | M2 | Super+Left/Right/Up/Down tile half/maximize/restore; Super+Ctrl+arrows tile quarters. |
| SNAP-004 | MUST | M2 | Dragging a snapped window away restores its pre-snap size, keeping the pointer at the same relative x in the title bar. |
| SNAP-005 | SHOULD | M2 | Holding Ctrl while dragging into an edge snaps without the preview delay. |
| SNAP-006 | MUST | M2 | Snapping respects panel exclusive zones and works per output. |
| SNAP-007 | SHOULD | M2 | Windows edge-attract to other windows and output edges within 8 px while moving (setting). |
