# Collapsed left application dock

New configurations start with the left panel collapsed. Explicit saved panel
preferences remain unchanged. In Collapse mode, saved favorites occupy the first slots in the left rail in
their saved order. Other running apps follow. Favorites stay in place when the
last window closes. Click to reopen a favorite, focus a single window, or pick
a live preview from a group. The primary dock includes windows from every
workspace and display. Click a picture or its title to focus that window.
Scroll or use Page Up and Page Down for more than nine windows. Escape closes
the picker. A dot marks a running app.

Right-click an app with an installed launcher and choose **Pin to dock**.
Right-click a favorite to unpin it or move it up or down. You can also drag a
favorite onto another visible favorite to move it to that slot. The **More
apps** menu includes overflow favorites and running apps with the same click
and right-click behavior. Missing launchers can still be unpinned.

The vertical clock and top expand button open the full system panel on click.
The existing panel shortcut also remains available. Hover never expands the
panel: the temporary peek, hover timers and overlay were removed. Ordinary app
tooltips and control feedback remain. The clock follows regional time format
and theme, updates on minute boundaries, and shares the legacy rail painter.

App popups use the existing lifted Dock region. Only one lifted dock surface
is selected at a time; never union disjoint left/right popup rectangles across
native windows. Super+D opens the primary overview or the existing secondary-display chooser.

Regression tests cover full expansion through both controls, app click ownership
and sustained hover over the button, clock, apps and blank space without expansion.

Run `python3 scripts/left-dock-demo.py` in a Wayland session for a disposable
nested desktop with two grouped Thunar windows (requires Thunar and
dbus-run-session). It uses private runtime/config directories and a separate
application bus. Close the preview to clean up its owned processes and state.
It does not install or restart the login session.

Validation after removing hover expansion: full shell suite passed 547 tests
with one ignored; `cargo build -p des-ui --locked -j2` passed. Preview helper
Python compilation and `git diff --check` passed.

Multiple windows are indicated by a neutral rounded badge at the tile's upper
right. It appears only for two or more windows and caps at 9+ to keep the icon
legible. Tooltip and accessible name retain the exact count. Urgency stays in
the opposite corner, separate from count, running state and active-app edge.

Badge validation: both focused rail interaction tests passed; shell build passed.
Native nested preview visibly confirms the upper-right count badge for two real
Thunar windows, with clock, app icon and running indicator remaining separate.
