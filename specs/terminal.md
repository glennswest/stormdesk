# Terminal — Spec

Prefix: TERM · Phase: M1

## Purpose
A window with a shell in it: `stormdesk-terminal`, the one app the first release needs (#81).

## Standards
- ECMA-48 control functions and the xterm control sequences programs find under `TERM=xterm-256color`.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| TERM-001 | MUST | M1 | A window runs the user's shell (`$SHELL`, else the account's, else `/bin/sh`), or the command after `-e`, as a login shell on a pseudo-terminal of its own, in the user's home directory, with `TERM=xterm-256color` and `COLORTERM=truecolor`. The window closes when it exits. |
| TERM-002 | MUST | M1 | Text is UTF-8. A character that is two cells wide takes two; combining marks join the character before them. |
| TERM-003 | MUST | M1 | Colours: the 16 named ones, the 256-colour palette and 24-bit; bold, dim, italic, underline, inverse and strikethrough. |
| TERM-004 | MUST | M1 | Full-screen programs work: cursor movement, erasing, inserting and deleting, scroll regions, tab stops, the alternate screen, application cursor keys, bracketed paste and status reports. |
| TERM-005 | MUST | M1 | The last 10,000 lines that left the top of the main screen can be scrolled back to with the wheel and with Shift+PageUp and Shift+PageDown; typing returns to the bottom. |
| TERM-006 | MUST | M1 | Resizing the window changes the rows and columns and tells the program (`TIOCSWINSZ`). Lines that no longer fit the height go to the scrollback. |
| TERM-007 | MUST | M1 | Dragging selects text; Ctrl+Shift+C copies it and Ctrl+Shift+V pastes. A line that wrapped is copied as one line. |
| TERM-008 | MUST | M1 | The window's title is the one the program sets, else the shell's name. |
| TERM-009 | MUST | M1 | A program's output cannot make the terminal send text of the program's choice to the shell: requests for the title or the clipboard are not answered, and control characters other than tab and newline are taken out of a paste. |
| TERM-010 | MUST | M1 | The menu and the About view follow the light or dark scheme (THEME-009); the text area is dark in both, with colours of its own. |
| TERM-012 | MUST | M1 | The text follows the desktop's size of text (THEME-012), and `terminal.text-size` makes it 0.9 to 1.5 times as large besides. The window opens with 80 × 24 characters of that size; changed while it is open, the window keeps its size and holds more or fewer. (#129) |
| TERM-011 | MUST | M1 | The text is drawn in a monospace font: the one that `terminal.font` names, where it is installed and its characters are all as wide (#129); else the system's choice where its characters are all as wide, else the first installed family of which that is true, those called "mono" before the others. Where there is none, each character is drawn in a cell of its own. So the cursor, the selection and the text are at the same place at every scale. (#124) |

## Acceptance tests
**TERM-003-a** — Given `ESC[1;38;5;196;48;2;1;2;3mX`, then X is bold, palette colour 196 on (1, 2, 3).
**TERM-004-a** — Given text on the screen, when a program enters the alternate screen, draws and
leaves it, then the screen and the cursor are as before.
**TERM-005-a** — Given a 3-row screen and 5 lines printed, then two are in the scrollback, oldest first.
**TERM-007-a** — Given a line longer than the width, when both its rows are selected, then the copy
has no line break in it.
**TERM-011-a** — Given text typed at a scale of 1, 1.5 or 2, along a line or wrapped onto the next, then the cursor's
block is right after the last character; so it is on a system without a font configuration.
**TERM-009-a** — Given a paste with `ESC[201~` in it while bracketed paste is on, then the program
gets the escape character taken out, so the paste cannot end early.
