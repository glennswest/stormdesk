# Theme — Spec

Prefix: THEME · Phase: M2

## Purpose
An original, calm, professional look: neutral greys, one accent colour, generous but compact
spacing, subtle depth. Original work — no reference assets from other projects.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| THEME-001 | MUST | M2 | Design tokens defined once in `stormdesk-theme`: colours (surface levels 0–3, text primary/secondary/disabled, accent, accent-text, success, warning, error, focus ring), spacing scale (2,4,8,12,16,24,32), radii (4,6,10), type scale (11,13,15,20,28 px), motion durations (100,150,200,250 ms), elevation shadows (0–3). |
| THEME-002 | MUST | M2 | Light and dark variants; accent selectable from 8 presets or custom; all text/background pairs meet WCAG 2.2 AA contrast (checked by a unit test). |
| THEME-003 | MUST | M2 | Slint style consumes tokens; no hard-coded colours in shell or settings `.slint` files (CI grep check). |
| THEME-004 | MUST | M2 | Export tokens as a GTK 3/4 colour scheme and a Qt colour scheme so third-party apps match; set `color-scheme` preference via the settings portal. |
| THEME-005 | MUST | M2 | Original icon theme following the Icon Theme Specification 0.13; fallback to the `hicolor` base. |
| THEME-006 | MUST | M2 | Original cursor theme; cursor-shape-v1 names supported. |
| THEME-007 | SHOULD | M3 | High-contrast variant and text scaling (100–200%). |
