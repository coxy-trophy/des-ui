//! Installed applications: reads the system's desktop entries and starts programs.

use std::collections::HashSet;
use std::os::unix::process::CommandExt;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// One launchable application, from a `.desktop` file.
#[derive(Debug, Clone, PartialEq)]
pub struct AppEntry {
    pub name: String,
    pub desktop_id: String,
    pub icon: Option<String>,
    pub startup_wm_class: Option<String>,
    /// The program and its arguments.
    pub exec: Vec<String>,
    /// Whether it must run inside a terminal.
    pub terminal: bool,
    /// The freedesktop categories it lists itself under.
    pub categories: Vec<String>,
}

/// The kinds the launcher sorts applications into, in the order it shows them.
pub const GROUPS: [&str; 10] = ["Internet", "Development", "Graphics", "Sound & video", "Office", "Games", "Security", "System", "Utilities", "Other"];

impl AppEntry {
    /// Which of [`GROUPS`] it belongs in, from the first of its categories that says.
    pub fn group(&self) -> &'static str {
        for category in &self.categories {
            let found = match category.as_str() {
                "Network" | "WebBrowser" | "Email" | "Chat" | "InstantMessaging" => "Internet",
                "Development" | "IDE" | "TextEditor" => "Development",
                "Graphics" | "Photography" | "2DGraphics" | "3DGraphics" | "RasterGraphics" | "VectorGraphics" => "Graphics",
                "AudioVideo" | "Audio" | "Video" | "Player" | "Music" => "Sound & video",
                "Office" | "WordProcessor" | "Spreadsheet" | "Presentation" | "Viewer" => "Office",
                "Game" => "Games",
                "Security" => "Security",
                "System" | "Settings" | "Monitor" | "PackageManager" | "TerminalEmulator" => "System",
                "Utility" | "Accessories" | "Archiving" | "FileManager" | "Calculator" => "Utilities",
                // Kali lists its tools under its own categories, such as kali-forensics.
                other if other.to_ascii_lowercase().starts_with("kali-") || other.starts_with("X-Kali") || other.to_ascii_lowercase().contains("security") => "Security",
                _ => continue,
            };
            return found;
        }
        "Other"
    }
}

/// The directories that hold desktop entries, most specific first.
fn entry_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());

    let mut dirs = vec![data_home.join("applications")];
    dirs.extend(data_dirs.split(':').map(|dir| PathBuf::from(dir).join("applications")));
    // Snap and Flatpak add themselves to XDG_DATA_DIRS only in some sessions.
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(data_home.join("flatpak/exports/share/applications"));
    dirs
}

/// Every application the user could start, sorted by name.
pub fn scan() -> Vec<AppEntry> {
    scan_dirs(entry_dirs())
}

fn scan_dirs(dirs: Vec<PathBuf>) -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for dir in dirs {
        let Ok(listing) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in listing.flatten() {
            let name = file.file_name();
            if !name.to_string_lossy().ends_with(".desktop") {
                continue;
            }
            // An entry in an earlier directory overrides the same file in a later one,
            // even if it only exists to hide the application.
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(mut entry) = std::fs::read_to_string(file.path()).ok().and_then(|text| parse(&text)) {
                entry.desktop_id = name.to_string_lossy().into_owned();
                entries.push(entry);
            }
        }
    }
    entries.sort_by_key(|entry| entry.name.to_lowercase());
    entries.dedup_by(|a, b| a.name == b.name && a.exec == b.exec);
    entries
}

/// Reads one desktop entry. Returns `None` for anything that should not be listed.
pub fn parse(text: &str) -> Option<AppEntry> {
    let (mut name, mut exec, mut terminal) = (None, None, false);
    let (mut icon, mut startup_wm_class) = (None, None);
    let mut categories = Vec::new();
    let mut in_main_group = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main_group = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !in_main_group {
            continue;
        }
        let value = value.trim();
        match key.trim() {
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" if value == "true" => return None,
            // Entries meant for one desktop only are that desktop's own settings pages.
            "OnlyShowIn" => return None,
            "Name" => name = Some(value.to_string()),
            "Exec" => exec = Some(split_exec(value)),
            "Terminal" => terminal = value == "true",
            "Icon" if !value.is_empty() => icon = Some(value.to_owned()),
            "StartupWMClass" if !value.is_empty() => startup_wm_class = Some(value.to_owned()),
            "Categories" => categories = value.split(';').map(str::trim).filter(|c| !c.is_empty()).map(str::to_owned).collect(),
            _ => {}
        }
    }
    let exec = exec.filter(|exec| !exec.is_empty())?;
    Some(AppEntry {
        name: name?,
        desktop_id: String::new(),
        icon,
        startup_wm_class,
        exec,
        terminal,
        categories,
    })
}

/// Splits an `Exec` value into arguments, following the desktop entry rules: double
/// quotes group words, a backslash escapes inside them, and `%f`-style placeholders
/// (which stand for files to open) are dropped.
pub fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_current = false;
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                has_current = true;
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '%' => match chars.next() {
                Some('%') => {
                    current.push('%');
                    has_current = true;
                }
                // A placeholder, or a stray percent sign at the end.
                _ => {}
            },
            c if c.is_whitespace() && !quoted => {
                if has_current {
                    args.push(std::mem::take(&mut current));
                    has_current = false;
                }
            }
            c => {
                current.push(c);
                has_current = true;
            }
        }
    }
    if has_current {
        args.push(current);
    }
    // Dropping a placeholder can leave an empty word behind, as in `--name=%c`.
    args.retain(|arg| !arg.is_empty());
    args
}

/// An application that can open files, with the kinds it says it handles and where
/// its `Exec` line takes them.
#[derive(Clone, Debug)]
pub struct Handler {
    pub entry: AppEntry,
    pub mime: Vec<String>,
    /// The argument position and code (f, F, u or U) of the file placeholder.
    files: Option<(usize, char)>,
}

/// Where in `Exec` the files go, as the argument index once placeholders are dropped.
pub fn file_placeholder(exec: &str) -> Option<(usize, char)> {
    let mut words = 0;
    let mut in_word = false;
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => { quoted = !quoted; in_word = true; },
            '\\' if quoted => { chars.next(); in_word = true; },
            '%' => match chars.peek().copied() {
                Some(code @ ('f' | 'F' | 'u' | 'U')) if !in_word => return Some((words, code)),
                Some(_) => { chars.next(); },
                None => {},
            },
            c if c.is_whitespace() && !quoted => { if in_word { words += 1; in_word = false; } },
            _ => in_word = true,
        }
    }
    None
}

/// Every application that opens files, read afresh.
pub fn handlers() -> Vec<Handler> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in entry_dirs() {
        let Ok(listing) = std::fs::read_dir(&dir) else { continue };
        for file in listing.flatten() {
            let name = file.file_name();
            if !name.to_string_lossy().ends_with(".desktop") || !seen.insert(name.clone()) { continue; }
            let Ok(text) = std::fs::read_to_string(file.path()) else { continue };
            let Some(mut entry) = parse(&text) else { continue };
            entry.desktop_id = name.to_string_lossy().into_owned();
            let mut mime = Vec::new();
            let mut files = None;
            let mut main = false;
            for line in text.lines().map(str::trim) {
                if line.starts_with('[') { main = line == "[Desktop Entry]"; continue; }
                if !main { continue; }
                if let Some(value) = line.strip_prefix("MimeType=") { mime = value.split(';').map(str::trim).filter(|m| !m.is_empty()).map(str::to_string).collect(); }
                if let Some(value) = line.strip_prefix("Exec=") { files = file_placeholder(value.trim()); }
            }
            out.push(Handler { entry, mime, files });
        }
    }
    out.sort_by_key(|h| h.entry.name.to_lowercase());
    out
}

fn xdg_mime(args: &[&str]) -> Option<String> {
    let output = Command::new("xdg-mime").args(args).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !text.is_empty()).then_some(text)
}
/// The kind of a file as the desktop names it, such as "application/pdf".
pub fn mime_of(path: &std::path::Path) -> Option<String> { xdg_mime(&["query", "filetype", &path.to_string_lossy()]) }
/// The desktop id of the application that opens a kind by default.
pub fn default_for(mime: &str) -> Option<String> { xdg_mime(&["query", "default", mime]) }
/// Makes an application the default for a kind.
pub fn set_default(desktop_id: &str, mime: &str) -> Result<(), String> {
    let status = Command::new("xdg-mime").args(["default", desktop_id, mime]).status().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("xdg-mime could not set the default ({status})")) }
}

/// Whether it is a window that takes files, rather than a tool run in a terminal.
pub fn opens_files(handler: &Handler) -> bool { handler.files.is_some() && !handler.entry.terminal }
/// Whether a handler says it opens `mime`, directly or as "image/*".
pub fn handles(handler: &Handler, mime: &str) -> bool {
    let family = mime.split('/').next().unwrap_or("");
    handler.mime.iter().any(|m| m == mime || m.strip_suffix("/*").is_some_and(|f| f == family))
}

fn file_uri(path: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) { uri.push(byte as char); } else { uri.push_str(&format!("%{byte:02X}")); }
    }
    uri
}

/// The command lines that open `files` with a handler: one for every file when it
/// takes one at a time, else one for all of them.
pub fn command_lines(handler: &Handler, files: &[PathBuf]) -> Vec<Vec<String>> {
    let as_arg = |path: &PathBuf, code: char| if code == 'u' || code == 'U' { file_uri(path) } else { path.to_string_lossy().into_owned() };
    let base = &handler.entry.exec;
    match handler.files {
        Some((at, code @ ('f' | 'u'))) => files.iter().map(|file| {
            let mut line = base.clone(); line.insert(at.min(line.len()), as_arg(file, code)); line
        }).collect(),
        Some((at, code)) => {
            let mut line = base.clone();
            let at = at.min(line.len());
            line.splice(at..at, files.iter().map(|f| as_arg(f, code)));
            vec![line]
        },
        None => { let mut line = base.clone(); line.extend(files.iter().map(|f| f.to_string_lossy().into_owned())); vec![line] },
    }
}

/// Opens `files` with a handler, detached, at most sixteen windows at once.
pub fn launch_with(handler: &Handler, files: &[PathBuf]) -> std::io::Result<()> {
    for line in command_lines(handler, files).into_iter().take(16) {
        launch(&AppEntry { exec: line, ..handler.entry.clone() })?;
    }
    Ok(())
}

/// Starts an application on its own, detached from the shell.
pub fn launch(entry: &AppEntry) -> std::io::Result<()> {
    let (program, args) = entry
        .exec
        .split_first()
        .ok_or_else(|| std::io::Error::other("nothing to run"))?;
    let mut command = Command::new(program);
    // Chromium exposes the rendered page to Linux accessibility clients when
    // started with this flag. Respect any explicit accessibility override.
    let executable = std::path::Path::new(program).file_name().and_then(|name| name.to_str());
    if matches!(executable, Some("brave" | "brave-browser" | "brave-browser-stable"
        | "chrome" | "google-chrome" | "google-chrome-stable" | "chromium"
        | "chromium-browser" | "microsoft-edge" | "microsoft-edge-stable" | "vivaldi" | "vivaldi-stable"
        | "chatgpt" | "ChatGPT" | "codex-launcher"))
        && !args.iter().any(|arg| arg.starts_with("--disable-renderer-accessibility"))
    {
        if std::env::var_os("ACCESSIBILITY_ENABLED").is_none() {
            command.env("ACCESSIBILITY_ENABLED", "1");
        }
        if !args.iter().any(|arg| arg.starts_with("--force-renderer-accessibility")) {
            command.arg("--force-renderer-accessibility");
        }
    }
    command.args(args).stdin(Stdio::null());
    // Qt 5 apps cannot follow the light/dark choice while running; they get the
    // matching style when they start.
    if let Some(style) = crate::app_theme::qt_style() {
        command.env("QT_STYLE_OVERRIDE", style);
    }
    // What the application prints is kept, to explain a window that never appears.
    match output_log(&entry.exec.join(" ")) {
        Some((out, err)) => command.stdout(out).stderr(err),
        None => command.stdout(Stdio::null()).stderr(Stdio::null()),
    };
    command
        // Its own process group: closing a terminal tab must not take it down.
        .process_group(0);
    if let Some(home) = std::env::var_os("HOME") {
        command.current_dir(home);
    }
    let mut child = command.spawn()?;
    // Collect the exit status when it comes, so no zombie process is left behind.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Opens `apps.log` in the state directory for a new application's output, starting
/// the file over once it has grown large.
fn output_log(command_line: &str) -> Option<(Stdio, Stdio)> {
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    let dir = state_home.join("des-ui");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("apps.log");
    let large = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 1024 * 1024);
    let mut file = OpenOptions::new()
        .create(true)
        .append(!large)
        .write(true)
        .truncate(large)
        .open(path)
        .ok()?;
    let _ = writeln!(file, "\n=== {} {command_line}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    Some((Stdio::from(file.try_clone().ok()?), Stdio::from(file)))
}

/// Open a local document without a shell and report the viewer's exit asynchronously.
pub fn open_document(path:PathBuf,ctx:eframe::egui::Context)->std::sync::mpsc::Receiver<Result<(),String>>{
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move||{
        let result=open_document_using(std::ffi::OsStr::new("xdg-open"),&path).map_err(|e|format!("Could not open document: {e}. Check the default viewer."));
        let _=tx.send(result);ctx.request_repaint();
    });rx
}
fn open_document_using(program:&std::ffi::OsStr,path:&std::path::Path)->std::io::Result<()>{
    if !path.is_absolute(){return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,"document path must be absolute"));}
    let status=Command::new(program).arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if status.success(){Ok(())}else{Err(std::io::Error::other(format!("viewer exited unsuccessfully ({status})")))}
}

/// Open an HTTP link through the desktop handler and return launch failures.
/// The caller limits outstanding workers; no shell interprets the destination.
pub fn open_url(url: String, ctx: eframe::egui::Context) -> std::sync::mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = open_url_using(std::ffi::OsStr::new("xdg-open"), &url)
            .map_err(|error| format!("{error}. Check that a default web browser is installed and configured."));
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    rx
}

fn open_url_using(program: &std::ffi::OsStr, url: &str) -> std::io::Result<()> {
    let destination = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    if url.len() > 16 * 1024 || url.chars().any(|c| c.is_control() || c.is_whitespace())
        || destination.is_none_or(|rest| rest.split(['/', '?', '#']).next().is_none_or(str::is_empty)) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid HTTP/HTTPS link"));
    }
    let status = Command::new(program).arg(url).stdin(Stdio::null())
        .stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if status.success() { Ok(()) }
    else { Err(std::io::Error::other(format!("The browser launcher failed ({status})"))) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn files_go_where_the_exec_line_asks_one_or_all_at_once() {
        assert_eq!(file_placeholder("gimp %U"), Some((1, 'U')));
        assert_eq!(file_placeholder("evince --fullscreen %f"), Some((2, 'f')));
        assert_eq!(file_placeholder("\"my app\" --name=%c"), None);
        let handler = |exec: &str| Handler { entry: AppEntry { name: "x".into(), desktop_id: "x.desktop".into(), icon: None, startup_wm_class: None, exec: split_exec(exec), terminal: false, categories: Vec::new() }, mime: vec!["image/*".into()], files: file_placeholder(exec) };
        let files = [PathBuf::from("/a b/1.png"), PathBuf::from("/2.png")];
        assert_eq!(command_lines(&handler("viewer %f --flag"), &files), vec![vec!["viewer", "/a b/1.png", "--flag"], vec!["viewer", "/2.png", "--flag"]]);
        assert_eq!(command_lines(&handler("viewer %U"), &files), vec![vec!["viewer", "file:///a%20b/1.png", "file:///2.png"]]);
        assert_eq!(command_lines(&handler("viewer"), &files[..1]), vec![vec!["viewer", "/a b/1.png"]]);
        assert!(handles(&handler("v %f"), "image/png") && !handles(&handler("v %f"), "text/plain"));
    }

    use super::*;

    #[test]
    fn browser_opener_passes_one_literal_url_and_reports_failures() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("browser");
        std::fs::write(&program, "#!/bin/sh\nprintf '%s' \"$1\" > \"$0.args\"\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let url = "https://example.org/?q=$(touch%20no)&a=b";
        open_url_using(program.as_os_str(), url).unwrap();
        assert_eq!(std::fs::read_to_string(program.with_extension("args")).unwrap(), url);
        std::fs::write(&program, "#!/bin/sh\nexit 3\n").unwrap();
        assert!(open_url_using(program.as_os_str(), url).is_err());
        assert!(open_url_using(program.as_os_str(), "file:///tmp/a").is_err());
        assert!(open_url_using(program.as_os_str(), "https://example.org/\nmalformed").is_err());
    }

    #[test]
    fn document_opener_preserves_path_arguments_and_reports_viewer_failure(){
        use std::os::unix::{fs::PermissionsExt,ffi::OsStringExt};
        let dir=tempfile::tempdir().unwrap();let program=dir.path().join("viewer");
        std::fs::write(&program,"#!/bin/sh\nprintf '%s' \"$1\" > \"$0.args\"\n").unwrap();
        std::fs::set_permissions(&program,std::fs::Permissions::from_mode(0o700)).unwrap();
        let path=dir.path().join(std::ffi::OsString::from_vec(b"literal-$(no-exec)-\xff.txt".to_vec()));
        open_document_using(program.as_os_str(),&path).unwrap();
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(std::fs::read(program.with_extension("args")).unwrap(),path.as_os_str().as_bytes());
        std::fs::write(&program,"#!/bin/sh\nexit 7\n").unwrap();
        assert!(open_document_using(program.as_os_str(),&path).is_err());
        assert!(open_document_using(program.as_os_str(),std::path::Path::new("relative")).is_err());
    }

    #[test]
    fn parses_icon_and_window_identity() {
        let entry = parse("[Desktop Entry]\nName=Editor\nExec=editor\nIcon=org.example.Editor\nStartupWMClass=editor-window\n").unwrap();
        assert_eq!(entry.icon.as_deref(), Some("org.example.Editor"));
        assert_eq!(entry.startup_wm_class.as_deref(), Some("editor-window"));
    }

    #[test]
    fn splits_exec_lines() {
        assert_eq!(split_exec("firefox %u"), ["firefox"]);
        assert_eq!(
            split_exec("/usr/bin/brave-browser-stable --profile-directory=Default %U"),
            ["/usr/bin/brave-browser-stable", "--profile-directory=Default"]
        );
        assert_eq!(
            split_exec(r#"env FOO=1 "/opt/My App/run" --title "a \"b\"" 100%%"#),
            ["env", "FOO=1", "/opt/My App/run", "--title", r#"a "b""#, "100%"]
        );
        assert_eq!(split_exec("app --name=%c --flag"), ["app", "--name=", "--flag"]);
        assert_eq!(split_exec("  "), Vec::<String>::new());
    }

    #[test]
    fn parses_an_application() {
        let entry = parse(
            "[Desktop Entry]\nType=Application\nName=Text Editor\nName[de]=Texteditor\n\
             Exec=gnome-text-editor %U\nTerminal=false\n\n[Desktop Action new-window]\n\
             Name=New Window\nExec=gnome-text-editor --new-window\n",
        );
        assert_eq!(
            entry,
            Some(AppEntry {
                name: "Text Editor".into(),
                desktop_id: String::new(), icon: None, startup_wm_class: None,
                exec: vec!["gnome-text-editor".into()],
                terminal: false, categories: Vec::new(),
            })
        );
    }

    #[test]
    fn skips_what_should_not_be_listed() {
        assert_eq!(parse("[Desktop Entry]\nType=Application\nName=A\nExec=a\nNoDisplay=true\n"), None);
        assert_eq!(parse("[Desktop Entry]\nType=Application\nName=A\nExec=a\nHidden=true\n"), None);
        assert_eq!(parse("[Desktop Entry]\nType=Application\nName=A\nExec=a\nOnlyShowIn=GNOME;\n"), None);
        assert_eq!(parse("[Desktop Entry]\nType=Link\nName=A\nURL=http://example.org\n"), None);
        assert_eq!(parse("[Desktop Entry]\nType=Application\nName=A\n"), None);
        assert_eq!(parse("not a desktop file"), None);
    }

    #[test]
    fn launches_a_program() {
        let marker = std::env::temp_dir().join(format!("des-launch-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let entry = AppEntry {
            name: "touch".into(),
            desktop_id: String::new(), icon: None, startup_wm_class: None,
            exec: vec!["touch".into(), marker.to_string_lossy().into_owned()],
            terminal: false, categories: Vec::new(),
        };
        launch(&entry).unwrap();
        let appeared = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            marker.exists()
        });
        let _ = std::fs::remove_file(&marker);
        assert!(appeared);
        assert!(launch(&AppEntry { exec: vec!["/nonexistent/program".into()], ..entry }).is_err());
    }

    #[test]
    fn user_desktop_entries_override_system_and_keep_filename_identity() {
        let fixture = tempfile::tempdir().unwrap();
        let user = fixture.path().join("user");
        let system = fixture.path().join("system");
        for dir in [&user, &system] { std::fs::create_dir(dir).unwrap(); }
        std::fs::write(system.join("editor.desktop"), "[Desktop Entry]\nName=System Editor\nExec=system-editor\n").unwrap();
        std::fs::write(user.join("editor.desktop"), "[Desktop Entry]\nName=User Editor\nExec=user-editor\nIcon=user-editor\n").unwrap();
        std::fs::write(system.join("hidden.desktop"), "[Desktop Entry]\nName=Hidden\nExec=hidden\n").unwrap();
        std::fs::write(user.join("hidden.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap();
        let entries = scan_dirs(vec![user, system]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].desktop_id, "editor.desktop");
        assert_eq!(entries[0].name, "User Editor");
        assert_eq!(entries[0].icon.as_deref(), Some("user-editor"));
    }

    #[test]
    fn reads_terminal_flag() {
        let entry = parse("[Desktop Entry]\nType=Application\nName=htop\nExec=htop\nTerminal=true\n").unwrap();
        assert!(entry.terminal);
    }
}
