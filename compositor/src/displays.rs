//! Display settings: reports the monitors to the shell and carries out the layouts
//! chosen there.
//!
//! Settings mode changes keep their visual confirmation. The projection shortcut
//! saves automatically after all requested displays start presenting frames.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::policy::ScreenMode;
use crate::{
    DesComp,
    monitors::{self, Saved},
};
use des_common::ipc::{
    DisplayChoice, DisplayInfo, DisplayProfile, DisplaySwitchResult, Displays, Event, Mode, Place,
    Setup, Usage,
};
use smithay::utils::{Logical, Rectangle};

/// How long a new layout waits to be confirmed.
pub const CONFIRM_WITHIN: Duration = Duration::from_secs(15);

/// Allow time for connectors to train and the compositor to present the new layout.
const PRESENT_WITHIN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Applying,
    Restoring,
    Defaults,
}

pub struct DisplaySwitch {
    ticket: u64,
    stage: Stage,
    pub(crate) started: Instant,
    previous: Vec<Saved>,
    configured: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum SwitchStep {
    Wait,
    Save,
    Restore,
    UseDefaults,
    Finish(DisplaySwitchResult),
}

fn switch_step(
    stage: Stage,
    matches: bool,
    same_connectors: bool,
    any_frame: bool,
    all_frames: bool,
    expired: bool,
) -> SwitchStep {
    use DisplaySwitchResult::{Failed, Recovered, Restored};
    use SwitchStep::{Finish, Restore, Save, UseDefaults, Wait};
    match stage {
        Stage::Applying if !matches || expired => Restore,
        Stage::Applying if all_frames => Save,
        Stage::Restoring if matches && all_frames => Finish(Restored),
        Stage::Restoring if !same_connectors && any_frame => Finish(Recovered),
        Stage::Restoring if expired => UseDefaults,
        Stage::Defaults if any_frame => Finish(Recovered),
        Stage::Defaults if expired => Finish(Failed),
        _ => Wait,
    }
}

fn snapshot(connected: &[DisplayInfo]) -> Vec<Saved> {
    connected
        .iter()
        .map(|monitor| Saved {
            connector: monitors::gnome_name(&monitor.name),
            width: monitor.current.width as i32,
            height: monitor.current.height as i32,
            rate: f64::from(monitor.current.refresh) / 1000.0,
            x: monitor.x,
            y: monitor.y,
            scale: f64::from(monitor.setup.scale) / 100.0,
            primary: monitor.main,
            turn: monitor.setup.turn,
            usage: monitor.setup.usage,
            own: true,
        })
        .collect()
}

fn same_connectors(layout: &[Saved], connected: &[DisplayInfo]) -> bool {
    layout.len() == connected.len()
        && connected.iter().all(|monitor| {
            let name = monitors::gnome_name(&monitor.name);
            layout.iter().any(|saved| saved.connector == name)
        })
}

fn layout_matches(layout: &[Saved], connected: &[DisplayInfo]) -> bool {
    same_connectors(layout, connected)
        && layout.iter().all(|saved| {
            connected.iter().any(|monitor| {
                saved.connector == monitors::gnome_name(&monitor.name)
                    && saved.usage == monitor.setup.usage
                    && (saved.usage == Usage::Off
                        || (saved.primary == monitor.main
                            && (saved.x, saved.y) == (monitor.x, monitor.y)
                            && saved.width == monitor.current.width as i32
                            && saved.height == monitor.current.height as i32
                            && (saved.rate * 1000.0 - f64::from(monitor.current.refresh)).abs()
                                <= 1.0
                            && (saved.scale * 100.0).round() as u32 == monitor.setup.scale
                            && saved.turn == monitor.setup.turn))
            })
        })
}

fn remembered_layout(
    profile: DisplayProfile,
    saved: Vec<Saved>,
    connected: &[DisplayInfo],
) -> Option<Vec<Saved>> {
    if !same_connectors(&saved, connected)
        || saved
            .iter()
            .filter(|monitor| monitor.primary && monitor.usage == Usage::Own)
            .count()
            != 1
    {
        return None;
    }
    let mut layout = saved;
    for saved in &mut layout {
        let monitor = connected
            .iter()
            .find(|monitor| monitors::gnome_name(&monitor.name) == saved.connector)?;
        if profile.usage(&monitor.name, saved.primary) != saved.usage
            || saved.primary && saved.usage != Usage::Own
            || !Setup::SCALES.contains(&((saved.scale * 100.0).round() as u32))
        {
            return None;
        }
        if saved.usage == Usage::Off {
            continue;
        }
        // Restore the geometry only when its timings are still offered. A
        // different projector or cable on the same port can change capabilities.
        let mode = monitor.modes.iter().find(|mode| {
            mode.width as i32 == saved.width
                && mode.height as i32 == saved.height
                && (f64::from(mode.refresh) - saved.rate * 1000.0).abs() <= 1.0
        })?;
        saved.rate = f64::from(mode.refresh) / 1000.0;
    }
    Some(layout)
}

fn projection_layout(profile: DisplayProfile, connected: &[DisplayInfo]) -> Option<Vec<Saved>> {
    let main = connected
        .iter()
        .filter(|m| profile.usage(&m.name, true) == Usage::Own)
        .min_by_key(|m| !m.main)?;
    let choices: Vec<_> = connected
        .iter()
        .map(|monitor| {
            let main = main.name == monitor.name;
            let usage = profile.usage(&monitor.name, main);
            DisplayChoice {
                stacked: false,
                name: monitor.name.clone(),
                mode: monitor.current,
                main,
                setup: Setup {
                    usage,
                    ..monitor.setup
                },
            }
        })
        .collect();
    layout_for(&choices, connected)
}

struct ParkedWindow {
    connector: String,
    place: Place,
}

#[derive(Default)]
pub struct DisplayPlacement {
    connectors: Vec<String>,
    parked: HashMap<u64, ParkedWindow>,
    modes: HashMap<(String, usize), ScreenMode>,
}

impl DisplayPlacement {
    pub fn forget(&mut self, window: u64) {
        self.parked.remove(&window);
    }

    /// Reuses a display's workspace tiling and dividers after it is re-enabled.
    fn move_modes(
        &mut self,
        previous: &[String],
        workspace: usize,
        modes: &mut Vec<ScreenMode>,
        has_virtual: bool,
    ) {
        for (name, &mode) in previous.iter().zip(modes.iter()) {
            self.modes.insert((name.clone(), workspace), mode);
        }
        let virtual_mode = modes.get(previous.len()).copied().filter(|_| has_virtual);
        *modes = self
            .connectors
            .iter()
            .map(|name| {
                self.modes
                    .get(&(name.clone(), workspace))
                    .copied()
                    .unwrap_or_default()
            })
            .chain(virtual_mode)
            .collect();
    }

    /// Find a window's live connector, or park its old slot while that output
    /// is disabled. Dialogs follow their parent in the normal arrangement code.
    fn move_window(&mut self, window: u64, origin: &str, place: Place) -> (usize, Option<Place>) {
        if let Some(screen) = self.parked.get(&window).and_then(|parked| {
            self.connectors
                .iter()
                .position(|name| *name == parked.connector)
        }) {
            let parked = self.parked.remove(&window).unwrap();
            return (screen, Some(parked.place));
        }
        if let Some(screen) = self.connectors.iter().position(|name| name == origin) {
            return (screen, None);
        }
        self.parked.entry(window).or_insert_with(|| ParkedWindow {
            connector: origin.into(),
            place,
        });
        (0, Some(Place::Hidden))
    }
}

/// Turns the user's choices into a layout: the monitors that are displays of their own
/// in a row or column in the order given, and those that mirror the main
/// display where it is. Returns `None` unless the choices name exactly the connected
/// monitors, each with a mode it offers.
pub fn layout_for(choices: &[DisplayChoice], connected: &[DisplayInfo]) -> Option<Vec<Saved>> {
    if choices.len() != connected.len() {
        return None;
    }
    // Exactly one main display, which is one of its own: the first such marked, or
    // the leftmost. Without any, nothing would be left to change this on.
    let own = |choice: &DisplayChoice| choice.setup.usage == Usage::Own;
    let main = choices
        .iter()
        .position(|choice| choice.main && own(choice))
        .or_else(|| choices.iter().position(own))?;
    let stacked = choices.first()?.stacked;
    if choices.iter().any(|c| c.stacked != stacked) { return None; }
    let (mut x, mut y) = (0_i32, 0_i32);
    let mut layout = Vec::new();
    for (index, choice) in choices.iter().enumerate() {
        let monitor = connected
            .iter()
            .find(|monitor| monitor.name == choice.name)?;
        if !monitor.modes.contains(&choice.mode)
            || layout
                .iter()
                .any(|saved: &Saved| saved.connector == monitors::gnome_name(&choice.name))
        {
            return None;
        }
        if !Setup::SCALES.contains(&choice.setup.scale)
            || !matches!(choice.setup.turn, 0 | 90 | 180 | 270)
        {
            return None;
        }
        layout.push(Saved {
            connector: monitors::gnome_name(&choice.name),
            width: choice.mode.width as i32,
            height: choice.mode.height as i32,
            rate: choice.mode.refresh as f64 / 1000.0,
            x: if own(choice) { x } else { 0 },
            y: if own(choice) { y } else { 0 },
            scale: choice.setup.scale as f64 / 100.0,
            primary: index == main,
            turn: choice.setup.turn,
            usage: choice.setup.usage,
            own: true,
        });
        if own(choice) {
            let (width, height) = choice.setup.logical(choice.mode);
            if stacked {
                y = y.checked_add(height)?;
            } else {
                x = x.checked_add(width)?;
            }
        }
    }
    // What mirrors the main display lies where it does.
    let (main_x, main_y) = (layout[main].x, layout[main].y);
    for saved in layout
        .iter_mut()
        .filter(|saved| saved.usage == Usage::Mirror)
    {
        saved.x = main_x;
        saved.y = main_y;
    }
    Some(layout)
}

impl DesComp {
    /// The DRM backend has stable connector names even as Wayland output indices
    /// are reordered, so live windows can remain on their own display.
    pub fn set_display_screens(
        &mut self,
        screens: Vec<Rectangle<i32, Logical>>,
        connectors: Vec<String>,
    ) {
        if !connectors.is_empty() && connectors != self.display_placement.connectors {
            let placement = &mut self.display_placement;
            let previous = std::mem::replace(&mut placement.connectors, connectors);
            if !previous.is_empty() {
                let has_virtual = self.virtual_output.is_some();
                let mut bring_forward = None;
                for (index, app) in self.apps.iter_mut().enumerate() {
                    let Some(origin) = previous.get(app.screen) else {
                        if has_virtual && app.screen == previous.len() {
                            app.screen = placement.connectors.len();
                        }
                        continue;
                    };
                    if app.dialog_of.is_some() {
                        continue;
                    }
                    let was_visible = app.workspace == self.workspace
                        && app.place != Place::Hidden
                        && !app.pinned;
                    let place = if app.workspace == self.workspace {
                        app.place
                    } else {
                        app.kept
                    };
                    let (screen, moved_place) = placement.move_window(app.window_id, origin, place);
                    app.screen = screen;
                    if let Some(place) = moved_place {
                        app.kept = place;
                        app.place = if app.workspace == self.workspace {
                            place
                        } else {
                            Place::Hidden
                        };
                        if was_visible
                            && place == Place::Hidden
                            && placement.parked.contains_key(&app.window_id)
                            && bring_forward.is_none_or(|(_, used)| app.used > used)
                        {
                            bring_forward = Some((index, app.used));
                        }
                    }
                }
                if let Some((index, _)) = bring_forward {
                    if !self.apps.iter().any(|app| {
                        app.screen == 0
                            && app.place != Place::Hidden
                            && !app.pinned
                            && app.dialog_of.is_none()
                    }) {
                        self.apps[index].place = Place::Main;
                    }
                }
                self.focus_screen = previous
                    .get(self.focus_screen)
                    .and_then(|origin| placement.connectors.iter().position(|name| name == origin))
                    .unwrap_or(0);
                placement.move_modes(&previous, self.workspace, &mut self.modes, has_virtual);
                for (workspace, modes) in self.kept_modes.iter_mut().enumerate() {
                    if workspace != self.workspace && !modes.is_empty() {
                        placement.move_modes(&previous, workspace, modes, has_virtual);
                    }
                }
                placement
                    .parked
                    .retain(|id, _| self.apps.iter().any(|app| app.window_id == *id));
            }
        }
        self.set_screens(screens);
    }

    /// What the shell is told about the monitors.
    pub fn display_report(&self) -> Displays {
        let monitors = self.hardware_displays().unwrap_or_else(|| {
            // In a window there is one display, and its size is the window's.
            self.screens
                .iter()
                .enumerate()
                .map(|(index, rect)| {
                    let mode = Mode {
                        width: rect.size.w.max(1) as u32,
                        height: rect.size.h.max(1) as u32,
                        refresh: 60_000,
                    };
                    DisplayInfo {
                        name: format!("WINDOW-{}", index + 1),
                        main: index == 0,
                        x: rect.loc.x,
                        y: rect.loc.y,
                        current: mode,
                        modes: vec![mode],
                        setup: Setup::default(),
                    }
                })
                .collect()
        });
        let pending = self.display_pending.as_ref().map_or(0, |(_, since)| {
            CONFIRM_WITHIN.saturating_sub(since.elapsed()).as_secs() as u32 + 1
        });
        Displays { pending, monitors }
    }

    /// Switches topology on behalf of the shortcut. Detailed mode changes in
    /// Settings use the separate, explicitly confirmed path below.
    pub fn switch_displays(
        &mut self,
        ticket: u64,
        profile: DisplayProfile,
        connectors: Vec<String>,
    ) {
        let result = if self.display_switch.is_some() || self.display_pending.is_some() {
            DisplaySwitchResult::Busy
        } else if let Some(connected) = self.hardware_displays().filter(|connected| {
            self.display_switch_available()
                && profile.available(connected)
                && connectors.len() == connected.len()
                && connected
                    .iter()
                    .all(|monitor| connectors.contains(&monitor.name))
        }) {
            if DisplayProfile::current(&connected) == Some(profile) {
                DisplaySwitchResult::Applied
            } else if let Some(candidate) = projection_layout(profile, &connected) {
                let candidate = monitors::remembered_projection(profile, &candidate)
                    .and_then(|saved| remembered_layout(profile, saved, &connected))
                    .unwrap_or(candidate);
                self.display_override = Some(candidate);
                let configured = self.reapply_displays();
                self.display_switch = Some(DisplaySwitch {
                    ticket,
                    stage: Stage::Applying,
                    started: Instant::now(),
                    previous: snapshot(&connected),
                    configured,
                });
                self.request_display_frames();
                return;
            } else {
                DisplaySwitchResult::Unavailable
            }
        } else {
            DisplaySwitchResult::Unavailable
        };
        self.tell(Event::display_switched(ticket, result));
    }

    pub fn cancel_display_switch(&mut self, ticket: u64) {
        if self
            .display_switch
            .as_ref()
            .is_some_and(|switch| switch.ticket == ticket && switch.stage == Stage::Applying)
        {
            self.restore_display_switch();
        }
    }

    fn restore_display_switch(&mut self) {
        let Some(mut switch) = self.display_switch.take() else {
            return;
        };
        tracing::warn!(
            ticket = switch.ticket,
            "restoring the previous display layout"
        );
        self.display_override = Some(switch.previous.clone());
        switch.stage = Stage::Restoring;
        switch.configured = self.reapply_displays();
        switch.started = Instant::now();
        self.display_switch = Some(switch);
        self.request_display_frames();
    }

    pub fn tick_display_switch(&mut self) {
        let Some(switch) = self.display_switch.as_ref() else {
            return;
        };
        if !self.display_switch_available() {
            return;
        }
        let Some(connected) = self.hardware_displays() else {
            return;
        };
        let (any_frame, all_frames) = self.display_frames_since(switch.started);
        let matches = switch.configured
            && self
                .display_override
                .as_ref()
                .is_some_and(|layout| layout_matches(layout, &connected));
        let step = switch_step(
            switch.stage,
            matches,
            same_connectors(&switch.previous, &connected),
            any_frame,
            all_frames,
            switch.started.elapsed() >= PRESENT_WITHIN,
        );
        let ticket = switch.ticket;
        let result = match step {
            SwitchStep::Wait => return,
            SwitchStep::Restore => {
                self.restore_display_switch();
                return;
            }
            SwitchStep::UseDefaults => {
                self.display_override = None;
                self.recover_display_defaults(switch.started);
                let switch = self.display_switch.as_mut().unwrap();
                switch.stage = Stage::Defaults;
                switch.started = Instant::now();
                self.request_display_frames();
                return;
            }
            SwitchStep::Save => {
                let candidate = self.display_override.as_ref().unwrap();
                match monitors::save_switch(&switch.previous, candidate) {
                    Ok(()) => DisplaySwitchResult::Applied,
                    Err(error) => {
                        tracing::error!(%error, "cannot save the switched display layout");
                        DisplaySwitchResult::SaveFailed
                    }
                }
            }
            SwitchStep::Finish(result) => result,
        };
        self.display_switch = None;
        self.tell(Event::display_switched(ticket, result));
    }

    /// Tries a layout chosen in the settings. It stays only if confirmed in time.
    pub fn apply_displays(&mut self, choices: Vec<DisplayChoice>) {
        if self.display_switch.is_some() {
            return;
        }
        let Some(connected) = self.hardware_displays() else {
            tracing::info!("display settings are ignored when running in a window");
            return;
        };
        let Some(layout) = layout_for(&choices, &connected) else {
            tracing::warn!(
                ?choices,
                "ignoring a display layout that does not fit the monitors"
            );
            return;
        };
        tracing::info!(?layout, "trying a display layout");
        // A second change before the first is confirmed still goes back to where
        // things stood before either.
        let previous = match self.display_pending.take() {
            Some((previous, _)) => previous,
            None => self.display_override.take(),
        };
        self.display_pending = Some((previous, Instant::now()));
        self.display_override = Some(layout);
        self.reapply_displays();
    }

    /// The user can see the new layout and wants it: save it.
    pub fn keep_displays(&mut self) {
        if self.display_pending.take().is_none() {
            return;
        }
        if let Some(layout) = &self.display_override {
            match monitors::save_own(layout) {
                Ok(()) => tracing::info!("display layout saved"),
                Err(e) => tracing::error!("cannot save the display layout: {e}"),
            }
        }
    }

    /// Goes back to the layout in force before the one being tried.
    pub fn revert_displays(&mut self) {
        let Some((previous, _)) = self.display_pending.take() else {
            return;
        };
        tracing::info!("display layout not confirmed, going back");
        match previous {
            Some(layout) => {
                self.display_override = Some(layout);
                self.reapply_displays();
            }
            // With nothing held in memory the saved layouts decide again. An empty
            // layout matches no monitor, so each is set up afresh from what is saved.
            None => {
                self.display_override = Some(Vec::new());
                self.reapply_displays();
                self.display_override = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(width: u32, height: u32, refresh: u32) -> Mode {
        Mode {
            width,
            height,
            refresh,
        }
    }

    fn connected() -> Vec<DisplayInfo> {
        vec![
            DisplayInfo {
                name: "eDP-1".into(),
                main: true,
                x: 0,
                y: 0,
                current: mode(1920, 1080, 60052),
                modes: vec![mode(1920, 1080, 60052), mode(1280, 720, 60000)],
                setup: Setup::default(),
            },
            DisplayInfo {
                name: "HDMI-A-1".into(),
                main: false,
                x: 1920,
                y: 0,
                current: mode(1920, 1080, 60000),
                modes: vec![mode(3840, 2160, 30000), mode(1920, 1080, 60000)],
                setup: Setup::default(),
            },
        ]
    }

    fn choice(name: &str, mode: Mode, main: bool) -> DisplayChoice {
        DisplayChoice {
            stacked: false,
            name: name.into(),
            mode,
            main,
            setup: Setup::default(),
        }
    }

    fn set(
        name: &str,
        mode: Mode,
        main: bool,
        scale: u32,
        turn: u16,
        usage: Usage,
    ) -> DisplayChoice {
        DisplayChoice {
            stacked: false,
            name: name.into(),
            mode,
            main,
            setup: Setup { scale, turn, usage },
        }
    }

    #[test]
    fn projection_requires_the_full_topology_and_fresh_frames_to_save() {
        use Stage::*;
        use SwitchStep::*;
        assert_eq!(switch_step(Applying, true, true, true, false, false), Wait);
        assert_eq!(switch_step(Applying, true, true, true, true, false), Save);
        assert_eq!(
            switch_step(Applying, false, true, true, true, false),
            Restore
        );
        assert_eq!(
            switch_step(Applying, true, true, true, false, true),
            Restore
        );
        assert_eq!(
            switch_step(Applying, false, false, true, false, false),
            Restore
        );
        assert_eq!(
            switch_step(Restoring, true, true, true, true, false),
            Finish(DisplaySwitchResult::Restored)
        );
        assert_eq!(
            switch_step(Restoring, false, false, true, false, false),
            Finish(DisplaySwitchResult::Recovered)
        );
        assert_eq!(
            switch_step(Restoring, false, true, false, false, true),
            UseDefaults
        );
        assert_eq!(
            switch_step(Defaults, false, false, true, false, false),
            Finish(DisplaySwitchResult::Recovered)
        );
        assert_eq!(
            switch_step(Defaults, false, false, false, false, true),
            Finish(DisplaySwitchResult::Failed)
        );
    }

    #[test]
    fn partial_modeset_cannot_pass_as_a_working_projection() {
        let connected = connected();
        let desired = projection_layout(DisplayProfile::Extend, &connected).unwrap();
        let actual = connected.clone();
        assert!(layout_matches(&desired, &actual));

        let mut unavailable = actual.clone();
        unavailable[1].setup.usage = Usage::Off;
        assert!(!layout_matches(&desired, &unavailable));
        assert!(!layout_matches(&desired, &actual[..1]));

        let mut wrong_mode = actual;
        wrong_mode[1].current.refresh = 30000;
        assert!(!layout_matches(&desired, &wrong_mode));
    }

    #[test]
    fn remembered_extend_restores_positions_and_rejects_stale_timings() {
        let connected = connected();
        let mut saved = snapshot(&connected);
        saved[0].x = 1100;
        saved[0].y = 320;
        saved[1].x = -820;
        saved[1].scale = 1.25;
        saved[1].turn = 90;
        saved[0].primary = false;
        saved[1].primary = true;
        assert_eq!(
            remembered_layout(DisplayProfile::Extend, saved.clone(), &connected),
            Some(saved.clone())
        );
        saved[1].rate = 123.0;
        assert_eq!(
            remembered_layout(DisplayProfile::Extend, saved, &connected),
            None
        );
    }

    #[test]
    fn windows_follow_connectors_and_return_to_their_slots() {
        let mut placement = DisplayPlacement {
            connectors: vec!["HDMI-A-1".into(), "eDP-1".into()],
            ..Default::default()
        };
        assert_eq!(placement.move_window(1, "eDP-1", Place::Side), (1, None));
        placement.connectors.remove(1);
        assert_eq!(
            placement.move_window(1, "eDP-1", Place::Side),
            (0, Some(Place::Hidden))
        );
        assert_eq!(
            placement.move_window(2, "eDP-1", Place::Main),
            (0, Some(Place::Hidden))
        );
        placement.forget(2);
        placement.connectors.insert(0, "eDP-1".into());
        assert_eq!(
            placement.move_window(1, "HDMI-A-1", Place::Main),
            (0, Some(Place::Side))
        );
        assert_eq!(placement.move_window(2, "HDMI-A-1", Place::Main), (1, None));
    }

    #[test]
    fn external_only_uses_both_external_displays() {
        let mut monitors = connected();
        let mut dock = monitors[1].clone();
        dock.name = "DP-1".into();
        monitors.push(dock);
        let desired = projection_layout(DisplayProfile::External, &monitors).unwrap();
        assert_eq!(
            desired
                .iter()
                .map(|display| display.usage)
                .collect::<Vec<_>>(),
            vec![Usage::Off, Usage::Own, Usage::Own]
        );
        assert_eq!(desired.iter().filter(|display| display.primary).count(), 1);
    }

    #[test]
    fn turned_and_scaled_monitors_take_the_room_they_come_to() {
        let (laptop, hdmi) = (mode(1920, 1080, 60052), mode(3840, 2160, 30000));
        // The first stands on its side at one and a half times: 1080 wide becomes 720.
        let layout = layout_for(
            &[
                set("eDP-1", laptop, true, 150, 90, Usage::Own),
                set("HDMI-A-1", hdmi, false, 200, 0, Usage::Own),
            ],
            &connected(),
        )
        .unwrap();
        assert_eq!((layout[0].x, layout[0].scale, layout[0].turn), (0, 1.5, 90));
        assert_eq!((layout[1].x, layout[1].scale), (720, 2.0));
        assert_eq!(
            layout_for(
                &[
                    set("eDP-1", laptop, true, 110, 0, Usage::Own),
                    choice("HDMI-A-1", hdmi, false)
                ],
                &connected()
            ),
            None,
            "not a scale on offer"
        );
        assert_eq!(
            layout_for(
                &[
                    set("eDP-1", laptop, true, 100, 45, Usage::Own),
                    choice("HDMI-A-1", hdmi, false)
                ],
                &connected()
            ),
            None,
            "not a quarter turn"
        );
    }

    #[test]
    fn mirrors_and_dark_monitors_take_no_room_and_are_never_main() {
        let (laptop, hdmi) = (mode(1920, 1080, 60052), mode(1920, 1080, 60000));
        let layout = layout_for(
            &[
                set("HDMI-A-1", hdmi, true, 100, 0, Usage::Mirror),
                set("eDP-1", laptop, false, 100, 0, Usage::Own),
            ],
            &connected(),
        )
        .unwrap();
        assert_eq!(
            (layout[0].x, layout[0].primary, layout[0].usage),
            (0, false, Usage::Mirror)
        );
        assert_eq!((layout[1].x, layout[1].primary), (0, true));
        let layout = layout_for(
            &[
                set("eDP-1", laptop, true, 100, 0, Usage::Off),
                set("HDMI-A-1", hdmi, false, 100, 0, Usage::Own),
            ],
            &connected(),
        )
        .unwrap();
        assert_eq!(
            (layout[1].x, layout[1].primary, layout[0].primary),
            (0, true, false)
        );
        let none = [
            set("eDP-1", laptop, true, 100, 0, Usage::Off),
            set("HDMI-A-1", hdmi, false, 100, 0, Usage::Mirror),
        ];
        assert_eq!(
            layout_for(&none, &connected()),
            None,
            "something has to be a display"
        );
    }

    #[test]
    fn stacks_logical_heights_and_mirrors_both_coordinates() {
        let mut inputs = connected();
        let mut mirror = inputs.iter().find(|m| m.name == "eDP-1").unwrap().clone();
        mirror.name = "DP-3".into();
        inputs.push(mirror);
        let mut choices = [
            set("HDMI-A-1", mode(3840, 2160, 30000), false, 200, 90, Usage::Own),
            choice("eDP-1", mode(1280, 720, 60000), true),
            set("DP-3", mode(1280, 720, 60000), false, 100, 0, Usage::Mirror),
        ];
        for c in &mut choices { c.stacked = true; }
        let saved = layout_for(&choices, &inputs).unwrap();
        assert_eq!((saved[0].x, saved[0].y), (0, 0));
        assert_eq!((saved[1].x, saved[1].y), (0, 1920));
        assert_eq!((saved[2].x, saved[2].y), (0, 1920));
        choices[0].stacked = false;
        assert!(layout_for(&choices, &inputs).is_none());
    }

    #[test]
    fn lays_monitors_out_left_to_right() {
        let layout = layout_for(
            &[
                choice("HDMI-A-1", mode(3840, 2160, 30000), true),
                choice("eDP-1", mode(1280, 720, 60000), false),
            ],
            &connected(),
        )
        .unwrap();
        assert_eq!(
            layout[0].connector, "HDMI-1",
            "saved under the name GNOME uses"
        );
        assert_eq!(
            (layout[0].x, layout[0].width, layout[0].primary),
            (0, 3840, true)
        );
        assert_eq!(
            (layout[1].x, layout[1].width, layout[1].primary),
            (3840, 1280, false)
        );
        assert_eq!(layout[0].rate, 30.0);
    }

    #[test]
    fn there_is_always_exactly_one_main_display() {
        let modes = (mode(1920, 1080, 60052), mode(1920, 1080, 60000));
        let none = layout_for(
            &[
                choice("eDP-1", modes.0, false),
                choice("HDMI-A-1", modes.1, false),
            ],
            &connected(),
        )
        .unwrap();
        assert_eq!(none.iter().filter(|saved| saved.primary).count(), 1);
        assert!(none[0].primary);
        let both = layout_for(
            &[
                choice("eDP-1", modes.0, true),
                choice("HDMI-A-1", modes.1, true),
            ],
            &connected(),
        )
        .unwrap();
        assert_eq!(both.iter().filter(|saved| saved.primary).count(), 1);
    }

    #[test]
    fn rejects_layouts_that_do_not_fit() {
        let good = mode(1920, 1080, 60052);
        let hdmi = mode(1920, 1080, 60000);
        assert_eq!(
            layout_for(&[choice("eDP-1", good, true)], &connected()),
            None,
            "a monitor is missing"
        );
        assert_eq!(
            layout_for(
                &[choice("eDP-1", good, true), choice("DP-9", hdmi, false)],
                &connected()
            ),
            None,
            "not connected"
        );
        assert_eq!(
            layout_for(
                &[
                    choice("eDP-1", mode(800, 600, 60000), true),
                    choice("HDMI-A-1", hdmi, false)
                ],
                &connected()
            ),
            None,
            "not a mode it offers"
        );
        assert_eq!(
            layout_for(
                &[choice("eDP-1", good, true), choice("eDP-1", good, false)],
                &connected()
            ),
            None,
            "named twice"
        );
    }
}
