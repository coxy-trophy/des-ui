//! Executes Companion requests through the same app, compositor and audio controls as the shell.
use crate::{
    apps::{self, AppEntry},
    desktop::Desktop,
    sensors,
};
use des_common::ipc::{Command, DesktopState, Place, WORKSPACES};
use eframe::egui;
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const NO_WINDOW: &str = "No matching window is open.";
const NO_DESKTOP: &str = "The desktop is unavailable.";
const POLL: Duration = Duration::from_millis(65);
const WINDOW_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    action: Kind,
    app: Option<String>,
    value: Option<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    OpenApp,
    FocusApp,
    MoveApp,
    SetVolume,
    InspectDesktop,
    FindApps,
    SwitchWorkspace,
}

enum Step {
    Open(String),
    Focus(String),
    Move(String, usize),
    Volume(u8),
    Inspect,
    FindApps(String),
    Workspace(usize),
}

fn decode(value: &Value) -> Result<VecDeque<Step>, &'static str> {
    let bad = "The desktop task contains an unsupported action or value.";
    let actions: Vec<Action> = serde_json::from_value(value.clone()).map_err(|_| bad)?;
    if !(1..=5).contains(&actions.len()) {
        return Err(bad);
    }
    actions
        .into_iter()
        .map(|action| {
            let app = action.app.as_deref().map(str::trim);
            if app.is_some_and(|name| {
                name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control)
            }) {
                return Err(bad);
            }
            Ok(match (action.action, app, action.value) {
                (Kind::OpenApp, Some(name), None) => Step::Open(name.to_owned()),
                (Kind::FocusApp, Some(name), None) => Step::Focus(name.to_owned()),
                (Kind::MoveApp, Some(name), Some(screen @ 1..=32)) => {
                    Step::Move(name.to_owned(), usize::from(screen) - 1)
                }
                (Kind::SetVolume, None, Some(percent @ 0..=100)) => Step::Volume(percent),
                (Kind::FindApps, Some(query), None) => Step::FindApps(query.to_owned()),
                (Kind::SwitchWorkspace, None, Some(number)) if (1..=WORKSPACES).contains(&usize::from(number)) => {
                    Step::Workspace(usize::from(number) - 1)
                }
                (Kind::InspectDesktop, None, None) => Step::Inspect,
                _ => return Err(bad),
            })
        })
        .collect()
}

fn same_id(left: &str, right: &str) -> bool {
    left.trim_end_matches(".desktop").to_lowercase()
        == right.trim_end_matches(".desktop").to_lowercase()
}

fn find_entry<'a>(
    entries: &'a [AppEntry],
    name: &str,
) -> Result<Option<&'a AppEntry>, &'static str> {
    let mut matches = entries.iter().filter(|entry| {
        same_id(&entry.desktop_id, name)
            || entry.name.to_lowercase() == name.to_lowercase()
            || entry
                .startup_wm_class
                .as_deref()
                .is_some_and(|class| same_id(class, name))
    });
    let entry = matches.next();
    if matches.next().is_some() {
        return Err("More than one application has that name. Use its full application ID.");
    }
    Ok(entry)
}

fn find_window(
    state: &DesktopState,
    name: &str,
    entry: Option<&AppEntry>,
) -> Result<Option<u64>, &'static str> {
    let mut matches = state.apps.iter().enumerate().filter(|(_, app)| {
        !app.dialog
            && !app.app_id.is_empty()
            && (same_id(&app.app_id, name)
                || entry.is_some_and(|entry| {
                    same_id(&app.app_id, &entry.desktop_id)
                        || entry
                            .startup_wm_class
                            .as_deref()
                            .is_some_and(|class| same_id(&app.app_id, class))
                }))
    });
    let Some((index, _)) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err("More than one matching window is open.");
    }
    state
        .window_ids
        .get(index)
        .copied()
        .map(Some)
        .ok_or("The compositor has not identified this window yet.")
}

enum WindowCheck {
    Focused,
    Moved(usize),
}

impl WindowCheck {
    fn observed(&self, state: &DesktopState, id: u64) -> bool {
        let Some(index) = state.window_ids.iter().position(|&window| window == id) else {
            return false;
        };
        match self {
            Self::Focused => state.focus == Some(index),
            Self::Moved(screen) => state
                .apps
                .get(index)
                .is_some_and(|app| app.screen == *screen && app.place != Place::Hidden),
        }
    }
}

enum Wait {
    Workspace { index: usize, deadline: Instant },
    Open {
        name: String,
        entry: AppEntry,
        deadline: Instant,
    },
    Window {
        id: u64,
        check: WindowCheck,
        deadline: Instant,
        summary: String,
    },
    Audio(Receiver<Result<String, &'static str>>),
}

enum Advance {
    Wait(Wait),
    Done(String),
    Failed(String),
}

pub struct Task {
    pub id: u64,
    steps: VecDeque<Step>,
    wait: Option<Wait>,
    results: Vec<String>,
    catalog: Option<Vec<AppEntry>>,
    failed: bool,
    pub progress: String,
}

impl Task {
    pub fn new(id: u64, actions: &Value) -> Result<Self, &'static str> {
        let steps = decode(actions)?;
        let progress = format!("Desktop task · 0/{}", steps.len());
        Ok(Self {
            id,
            steps,
            wait: None,
            results: Vec::new(),
            catalog: None,
            failed: false,
            progress,
        })
    }

    pub fn succeeded(&self) -> bool {
        !self.failed
    }

    pub fn will_focus_app(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Step::Open(_) | Step::Focus(_) | Step::Move(..)))
    }

    /// A step that has already reached the desktop may finish even after cancellation.
    pub fn stopped(mut self) -> String {
        self.results.push(if self.wait.is_some() {
            "Stopped. A step already sent to the desktop may have taken effect.".into()
        } else {
            "Stopped the desktop task.".into()
        });
        self.results.join("\n")
    }

    pub fn tick(&mut self, ctx: &egui::Context, desktop: Option<&mut Desktop>) -> Option<String> {
        let desktop = desktop.filter(|desktop| desktop.connected() && !desktop.locked);
        let advance = match desktop {
            Some(desktop) => match self.wait.take() {
                Some(wait) => observe(wait, &desktop.state),
                None => {
                    let remaining = self.steps.len();
                    let step = self.steps.pop_front()?;
                    self.progress = format!(
                        "Desktop task · {}/{}",
                        self.results.len() + 1,
                        self.results.len() + remaining
                    );
                    self.start(ctx, desktop, step)
                }
            },
            None => Advance::Failed(NO_DESKTOP.into()),
        };
        match advance {
            Advance::Wait(wait) => self.wait = Some(wait),
            Advance::Done(summary) => self.results.push(summary),
            Advance::Failed(reason) => {
                self.failed = true;
                self.results.push(reason);
                if !self.steps.is_empty() {
                    self.results
                        .push("The remaining steps were skipped.".into());
                }
                return Some(self.results.join("\n"));
            }
        }
        if self.wait.is_none() && self.steps.is_empty() {
            return Some(self.results.join("\n"));
        }
        ctx.request_repaint_after(POLL);
        None
    }

    fn start(&mut self, ctx: &egui::Context, desktop: &mut Desktop, step: Step) -> Advance {
        let (name, intent) = match step {
            Step::Open(name) => (name, Intent::Open),
            Step::Focus(name) => (name, Intent::Focus),
            Step::Move(name, screen) => (name, Intent::Move(screen)),
            Step::FindApps(query) => {
                let entries = self.catalog.get_or_insert_with(apps::scan);
                return Advance::Done(discover(entries, &query));
            }
            Step::Workspace(index) => {
                if desktop.state.workspace == index {
                    return Advance::Done(format!("Workspace {} is already active.", index + 1));
                }
                if desktop.send(Command::Workspace(index)).is_err() {
                    return Advance::Failed(NO_DESKTOP.into());
                }
                return Advance::Wait(Wait::Workspace { index, deadline: Instant::now() + WINDOW_TIMEOUT });
            }
            Step::Inspect => return Advance::Done(inspect(&desktop.state)),
            Step::Volume(percent) => {
                let (send, receive) = mpsc::channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = send.send(set_volume(percent));
                    ctx.request_repaint();
                });
                return Advance::Wait(Wait::Audio(receive));
            }
        };
        let entries = self.catalog.get_or_insert_with(apps::scan);
        let result = (|| {
            let entry = find_entry(entries, &name)?;
            let label = entry.map_or(name.as_str(), |entry| entry.name.as_str());
            let (screen, check, summary) = match intent {
                Intent::Open => (None, WindowCheck::Focused, format!("Opened {label}.")),
                Intent::Focus => (None, WindowCheck::Focused, format!("Focused {label}.")),
                Intent::Move(screen) => {
                    if screen >= desktop.state.screens {
                        return Err("That display is unavailable. Extend the desktop to use it.");
                    }
                    (
                        Some(screen),
                        WindowCheck::Moved(screen),
                        format!("Moved {label} to display {}.", screen + 1),
                    )
                }
            };
            let deadline = Instant::now() + WINDOW_TIMEOUT;
            if let Some(id) = find_window(&desktop.state, &name, entry)? {
                if check.observed(&desktop.state, id) {
                    return Ok(Advance::Done(match intent {
                        Intent::Open => format!("{label} is already open."),
                        Intent::Focus => format!("{label} is already focused."),
                        Intent::Move(screen) => {
                            format!("{label} is already on display {}.", screen + 1)
                        }
                    }));
                }
                desktop
                    .send(Command::CompanionWindow { id, screen })
                    .map_err(|_| NO_DESKTOP)?;
                return Ok(Advance::Wait(Wait::Window {
                    id,
                    check,
                    deadline,
                    summary,
                }));
            }
            if !matches!(intent, Intent::Open) {
                return Err(NO_WINDOW);
            }
            let entry = entry.ok_or("No installed application has that name.")?;
            if entry.terminal {
                return Err("This app requires a terminal.");
            }
            apps::launch(entry).map_err(|_| "The application could not be started.")?;
            Ok(Advance::Wait(Wait::Open {
                name,
                entry: entry.clone(),
                deadline,
            }))
        })();
        result.unwrap_or_else(|error| Advance::Failed(error.to_owned()))
    }
}

enum Intent {
    Open,
    Focus,
    Move(usize),
}

fn observe(wait: Wait, state: &DesktopState) -> Advance {
    match &wait {
        Wait::Workspace { index, deadline } => {
            if state.workspace == *index {
                return Advance::Done(format!("Workspace {} is active.", index + 1));
            }
            if Instant::now() >= *deadline {
                return Advance::Failed("Could not confirm the workspace switch.".into());
            }
        }

        Wait::Open {
            name,
            entry,
            deadline,
        } => match find_window(state, name, Some(entry)) {
            Ok(Some(_)) => return Advance::Done(format!("Opened {}.", entry.name)),
            Ok(None) | Err("The compositor has not identified this window yet.")
                if Instant::now() < *deadline => {}
            Ok(None) => {
                return Advance::Failed(format!(
                    "Could not verify that {} opened a window.",
                    entry.name
                ));
            }
            Err(error) => return Advance::Failed(error.into()),
        },
        Wait::Window {
            id,
            check,
            deadline,
            summary,
        } => {
            if check.observed(state, *id) {
                return Advance::Done(summary.clone());
            }
            if Instant::now() >= *deadline {
                return Advance::Failed("Could not verify the requested window change.".into());
            }
        }
        Wait::Audio(receive) => match receive.try_recv() {
            Ok(Ok(summary)) => return Advance::Done(summary),
            Ok(Err(error)) => return Advance::Failed(error.into()),
            Err(TryRecvError::Disconnected) => {
                return Advance::Failed("The volume check stopped.".into());
            }
            Err(TryRecvError::Empty) => {}
        },
    }
    Advance::Wait(wait)
}

fn inspect(state: &DesktopState) -> String {
    let focused = state.focus.and_then(|index| state.apps.get(index));
    let safe_title = |title: &str| title.chars().filter(|c| !c.is_control()).take(100).collect::<String>();
    let focus = focused.map_or_else(|| "DesOS shell".to_owned(), |app| {
        format!("{} ({})", safe_title(&app.app_id), safe_title(&app.title))
    });
    let apps = state.apps.iter()
        .filter(|app| !app.dialog && !app.app_id.is_empty())
        .take(12)
        .map(|app| format!("{} (display {}, workspace {})",
                           safe_title(&app.app_id), app.screen + 1, app.workspace + 1))
        .collect::<Vec<_>>();
    let displays = if state.screens == 1 {
        "1 display".into()
    } else {
        format!("{} displays", state.screens)
    };
    let windows = if apps.is_empty() {
        "No identifiable windows are open.".into()
    } else {
        apps.join(", ")
    };
    format!("{displays}. Current workspace {}. Focused: {focus}. Open windows: {windows}", state.workspace + 1)
}

fn discover(entries: &[AppEntry], query: &str) -> String {
    let query = query.to_lowercase();
    let matches = entries.iter().filter(|entry| {
        entry.name.to_lowercase().contains(&query) || entry.desktop_id.to_lowercase().contains(&query)
            || entry.group().to_lowercase().contains(&query)
            || entry.categories.iter().any(|category| category.to_lowercase().contains(&query))
    }).take(12).map(|entry| {
        let label: String = entry.name.chars().filter(|c| !c.is_control()).take(80).collect();
        let id: String = entry.desktop_id.chars().filter(|c| !c.is_control()).take(128).collect();
        format!("{label} ({id})")
    }).collect::<Vec<_>>();
    if matches.is_empty() { "No matching installed apps.".into() } else { matches.join("\n") }
}

fn set_volume(percent: u8) -> Result<String, &'static str> {
    let wpctl = sensors::find_program("wpctl").ok_or("Output volume control is unavailable.")?;
    let sink = "@DEFAULT_AUDIO_SINK@";
    let limit = Duration::from_secs(2);
    let value = format!("{percent}%");
    sensors::run_bounded(&wpctl, &["set-volume", sink, &value], limit)
        .ok_or("The sound service did not accept the volume change.")?;
    let output = sensors::run_bounded(&wpctl, &["get-volume", sink], limit)
        .ok_or("The sound service did not confirm the new volume.")?;
    let (level, muted) = crate::sysmon::output_volume(&output)
        .ok_or("The sound service did not confirm the new volume.")?;
    if level != percent {
        return Err("The sound service reported a different volume.");
    }
    let note = if muted { " Output is still muted." } else { "" };
    Ok(format!("Set output volume to {level}%.{note}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use des_common::ipc::{AppInfo, Place};
    use serde_json::json;

    #[test]
    fn validates_the_entire_batch_before_execution() {
        let batch = json!([
            {"action":"open_app", "app":"Files", "value":null},
            {"action":"move_app", "app":"Files", "value":2},
            {"action":"set_volume", "app":null, "value":30}
        ]);
        assert_eq!(decode(&batch).unwrap().len(), 3);
        let mut invalid = batch;
        invalid[2]["value"] = json!(101);
        assert!(decode(&invalid).is_err());
    }

    #[test]
    fn workspace_switch_waits_for_the_target_and_rejects_invalid_numbers() {
        let action = |number| json!([{"action":"switch_workspace","value":number,"app":null}]);
        assert!(decode(&action(0)).is_err());
        assert!(decode(&action(WORKSPACES + 1)).is_err());
        assert!(matches!(decode(&action(2)).unwrap().front(), Some(Step::Workspace(1))));
        let wait = || Wait::Workspace { index: 1, deadline: Instant::now() + WINDOW_TIMEOUT };
        assert!(matches!(observe(wait(), &DesktopState::default()), Advance::Wait(_)));
        let switched = DesktopState {workspace: 1, ..Default::default()};
        assert!(matches!(observe(wait(), &switched), Advance::Done(_)));
    }

    #[test]
    fn targets_a_stable_window_and_requires_an_observed_move() {
        let files = AppInfo {
            app_id: "des-files".into(),
            title: "Files".into(),
            screen: 0,
            workspace: 0,
            place: Place::Main,
            pinned: false,
            urgent: false,
            dialog: false,
        };
        let mut state = DesktopState {
            screens: 2,
            apps: vec![files.clone()],
            window_ids: vec![42],
            ..Default::default()
        };
        assert_eq!(find_window(&state, "des-files", None), Ok(Some(42)));
        let check = WindowCheck::Moved(1);
        assert!(!check.observed(&state, 42));
        state.apps.insert(0, files);
        state.window_ids.insert(0, 17);
        assert!(find_window(&state, "des-files", None).is_err());
        state.apps[0].screen = 1;
        assert!(!check.observed(&state, 42));
        state.apps[1].screen = 1;
        assert!(check.observed(&state, 42));
    }
}
