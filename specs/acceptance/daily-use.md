# Daily-use acceptance script (M2 exit)

Run on bare metal with two outputs (one at 150% scale). Record any defect as an issue.

1. Log in from the display manager into the stormdesk session. Panel appears within 2 s of the session start.
2. Open the menu with Super; type "term"; Enter. Terminal opens centred on the pointer's output.
3. Open a browser, a text editor and a file manager from the menu via categories (mouse only).
4. Pin the text editor to the panel via right-click; close it; relaunch from the pin.
5. Alt+Tab through all windows; quick-tap Alt+Tab twice to bounce between two windows.
6. Snap the editor left and the browser right by dragging; quarter-tile the file manager with Super+Ctrl+arrows.
7. Move the browser to workspace 2 with Ctrl+Alt+Shift+Right; open the overview with Ctrl+Alt+Up; drag it back.
8. Trigger a notification (`notify-send`); click it; check history in the panel.
9. Change volume by scrolling on the sound icon; OSD appears.
10. Unplug the second output; windows move to the remaining output, none off-screen. Replug.
11. Kill the shell process; it returns within 2 s with all windows intact.
12. Switch to dark theme and a new accent colour; shell, settings, and a GTK app all update live.
13. Lock with Super+L; unlock. Log out; logout lists any app blocking.
