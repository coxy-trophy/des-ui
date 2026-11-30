//! Reads the display layout the user saved in GNOME (`~/.config/monitors.xml`), so that
//! this desktop drives each monitor in a mode already known to work on it, arranged the
//! way the monitors physically stand.

use std::{io::Write, path::PathBuf};

use des_common::ipc::{DisplayProfile, Usage, built_in_display};

/// One monitor's saved settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// The connector, as GNOME names it (see [`gnome_name`]).
    pub connector: String,
    pub width: i32,
    pub height: i32,
    /// Refresh rate in Hz.
    pub rate: f64,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub primary: bool,
    /// Quarter turns clockwise, in degrees.
    pub turn: u16,
    pub usage: Usage,
    /// Saved by this desktop, as opposed to read from GNOME: the scale is one this
    /// desktop was asked for, and the position allows for it.
    pub own: bool,
}

/// The layout to use for a set of connected monitors.
#[derive(Debug, Default, PartialEq)]
pub struct Layout {
    pub monitors: Vec<Saved>,
    /// Whether the positions describe exactly the connected set, and so can be used.
    /// Otherwise only the modes are meaningful.
    pub arranged: bool,
}

impl Layout {
    pub fn get(&self, connector: &str) -> Option<&Saved> {
        self.monitors.iter().find(|saved| saved.connector == connector)
    }
}

/// The name GNOME gives a connector the kernel calls `kernel`: the same, except that
/// `HDMI-A-1` is `HDMI-1`.
pub fn gnome_name(kernel: &str) -> String {
    kernel.replacen("HDMI-A-", "HDMI-", 1)
}

/// The text between `<name>` and `</name>`, for each occurrence in `text`.
fn blocks<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        let body = &rest[start + open.len()..];
        let Some(end) = body.find(&close) else {
            break;
        };
        found.push(&body[..end]);
        rest = &body[end + close.len()..];
    }
    found
}

fn value<T: std::str::FromStr>(text: &str, name: &str) -> Option<T> {
    blocks(text, name).first()?.trim().parse().ok()
}

/// Every saved configuration, each a list of the monitors it turns on.
pub fn parse(text: &str) -> Vec<Vec<Saved>> {
    blocks(text, "configuration")
        .into_iter()
        .map(|configuration| {
            blocks(configuration, "logicalmonitor")
                .into_iter()
                .filter_map(|logical| {
                    let mode = blocks(logical, "mode").first().copied()?;
                    Some(Saved {
                        connector: value(logical, "connector")?,
                        width: value(mode, "width")?,
                        height: value(mode, "height")?,
                        rate: value(mode, "rate")?,
                        x: value(logical, "x")?,
                        y: value(logical, "y")?,
                        scale: value(logical, "scale").unwrap_or(1.0),
                        primary: value::<String>(logical, "primary").is_some_and(|primary| primary == "yes"),
                        turn: 0,
                        usage: Usage::Own,
                        own: false,
                    })
                })
                .collect()
        })
        .collect()
}

/// Chooses what applies to the `connected` monitors (GNOME names): the configuration
/// saved for exactly that set, or failing that, each monitor's mode from wherever it
/// appears.
pub fn pick(configurations: &[Vec<Saved>], connected: &[String]) -> Layout {
    let exact = configurations.iter().find(|configuration| {
        configuration.len() == connected.len()
            && connected.iter().all(|name| configuration.iter().any(|saved| &saved.connector == name))
    });
    if let Some(configuration) = exact {
        return Layout {
            monitors: configuration.clone(),
            // GNOME's positions allow for GNOME's scaling, which is not taken over.
            arranged: configuration.iter().all(|saved| saved.own || saved.scale == 1.0),
        };
    }
    Layout {
        monitors: connected
            .iter()
            .filter_map(|name| configurations.iter().flatten().find(|saved| &saved.connector == name))
            .cloned()
            .collect(),
        arranged: false,
    }
}

/// Reads layouts saved by this desktop's own display settings: blocks separated by
/// blank lines, one monitor per line as `<connector> <width>x<height>@<Hz> <x>,<y>`,
/// then any of ` main` for the main display, ` scale=<factor>`, ` turn=<degrees>`,
/// ` mirror` and ` off`.
pub fn parse_own(text: &str) -> Vec<Vec<Saved>> {
    let mut configurations = Vec::new();
    let mut block: Vec<Saved> = Vec::new();
    for line in text.lines().chain([""]) {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            if !block.is_empty() {
                configurations.push(std::mem::take(&mut block));
            }
            continue;
        }
        let parsed = (|| {
            let mut words = line.split_whitespace();
            let connector = words.next()?.to_string();
            let (size, rate) = words.next()?.split_once('@')?;
            let (width, height) = size.split_once('x')?;
            let (x, y) = words.next()?.split_once(',')?;
            let mut saved = Saved {
                connector,
                width: width.parse().ok()?,
                height: height.parse().ok()?,
                rate: rate.parse().ok()?,
                x: x.parse().ok()?,
                y: y.parse().ok()?,
                scale: 1.0,
                primary: false,
                turn: 0,
                usage: Usage::Own,
                own: true,
            };
            for word in words {
                match word.split_once('=') {
                    None if word == "main" => saved.primary = true,
                    None if word == "mirror" => saved.usage = Usage::Mirror,
                    None if word == "off" => saved.usage = Usage::Off,
                    Some(("scale", scale)) => saved.scale = scale.parse().ok().filter(|scale| (0.5..=4.0).contains(scale))?,
                    Some(("turn", turn)) => saved.turn = turn.parse().ok().filter(|turn| matches!(turn, 0 | 90 | 180 | 270))?,
                    _ => return None,
                }
            }
            Some(saved)
        })();
        // A line that cannot be read spoils its whole layout, not the file.
        match parsed {
            Some(saved) => block.push(saved),
            None => {
                block.clear();
                block.push(Saved {
                    connector: String::new(),
                    width: 0,
                    height: 0,
                    rate: 0.0,
                    x: 0,
                    y: 0,
                    scale: 0.0,
                    primary: false,
                    turn: 0,
                    usage: Usage::Own,
                    own: true,
                });
            }
        }
    }
    configurations.retain(|block| block.iter().all(|saved| !saved.connector.is_empty()));
    configurations
}

fn format_own(configurations: &[Vec<Saved>]) -> String {
    let mut text = String::from("# Current display layouts, one block per connected set.\n");
    write_layouts(&mut text, configurations);
    text
}

fn write_layouts(text: &mut String, configurations: &[Vec<Saved>]) {
    for block in configurations {
        text.push('\n');
        for saved in block {
            let mut more = String::new();
            if saved.primary {
                more.push_str(" main");
            }
            if saved.scale != 1.0 {
                more.push_str(&format!(" scale={}", saved.scale));
            }
            if saved.turn != 0 {
                more.push_str(&format!(" turn={}", saved.turn));
            }
            match saved.usage {
                Usage::Own => {}
                Usage::Mirror => more.push_str(" mirror"),
                Usage::Off => more.push_str(" off"),
            }
            text.push_str(&format!(
                "{} {}x{}@{:.3} {},{}{more}\n",
                saved.connector, saved.width, saved.height, saved.rate, saved.x, saved.y
            ));
        }
    }
}

fn own_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|dir| dir.join("des-ui/displays"))
}

/// Whether two layouts are for the same set of monitors.
fn same_set(a: &[Saved], b: &[Saved]) -> bool {
    a.len() == b.len() && a.iter().all(|saved| b.iter().any(|other| other.connector == saved.connector))
}

/// Puts `layout` among `configurations`, in place of any for the same monitors.
pub fn replace(configurations: &mut Vec<Vec<Saved>>, layout: &[Saved]) {
    configurations.retain(|block| !same_set(block, layout));
    configurations.push(layout.to_vec());
}

#[derive(Default)]
struct DisplayLayouts {
    active: Vec<Vec<Saved>>,
    projections: [Vec<Vec<Saved>>; 4],
}

impl DisplayLayouts {
    fn parse(text: &str) -> Self {
        let mut sections = text.split("\n# projection ");
        let mut layouts = Self {
            active: parse_own(sections.next().unwrap_or("")),
            ..Self::default()
        };
        for section in sections {
            let Some((name, body)) = section.split_once('\n') else { continue };
            if let Some(index) = DisplayProfile::ALL.iter().position(|profile| profile.word() == name) {
                layouts.projections[index].extend(parse_own(body));
            }
        }
        layouts
    }

    fn format(&self) -> String {
        let mut text = format_own(&self.active);
        for (profile, layouts) in DisplayProfile::ALL.into_iter().zip(&self.projections) {
            if !layouts.is_empty() {
                text.push_str(&format!("\n# projection {}\n", profile.word()));
                write_layouts(&mut text, layouts);
            }
        }
        text
    }

    fn remember(&mut self, layout: &[Saved]) {
        if layout.len() < 2 {
            return;
        }
        let laptop = layout.iter().any(|saved| built_in_display(&saved.connector))
            && layout.iter().any(|saved| !built_in_display(&saved.connector));
        let index = DisplayProfile::ALL.iter().position(|profile| {
            (laptop || matches!(profile, DisplayProfile::Duplicate | DisplayProfile::Extend))
                && layout.iter().all(|saved| saved.usage == profile.usage(&saved.connector, saved.primary))
        });
        if let Some(index) = index {
            replace(&mut self.projections[index], layout);
        }
    }
}

fn save_layout(layout: &[Saved], previous: Option<&[Saved]>) -> std::io::Result<()> {
    let path = own_path().ok_or_else(|| std::io::Error::other("no home directory"))?;
    let mut layouts = match std::fs::read_to_string(&path) {
        Ok(text) => DisplayLayouts::parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DisplayLayouts::default(),
        Err(error) => return Err(error),
    };
    if let Some(previous) = previous {
        layouts.remember(previous);
    }
    layouts.remember(layout);
    replace(&mut layouts.active, layout);
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no display settings directory"))?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(layouts.format().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Saves the settings and the latest working arrangement for its projection mode.
pub fn save_own(layout: &[Saved]) -> std::io::Result<()> {
    save_layout(layout, None)
}

/// Remember the arrangement left by a quick switch and the one just verified.
pub fn save_switch(previous: &[Saved], layout: &[Saved]) -> std::io::Result<()> {
    save_layout(layout, Some(previous))
}

pub fn remembered_projection(profile: DisplayProfile, layout: &[Saved]) -> Option<Vec<Saved>> {
    let text = std::fs::read_to_string(own_path()?).ok()?;
    let layouts = DisplayLayouts::parse(&text);
    let index = DisplayProfile::ALL.iter().position(|candidate| *candidate == profile)?;
    layouts.projections[index].iter().find(|saved| same_set(saved, layout)).cloned()
}

/// Every saved active layout, with this desktop's own layout ahead of GNOME's.
pub fn load_all() -> Vec<Vec<Saved>> {
    let mut configurations = own_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| DisplayLayouts::parse(&text).active)
        .unwrap_or_default();
    configurations.extend(load());
    configurations
}

/// Reads GNOME's saved configurations; none if there is no such file.
fn load() -> Vec<Vec<Saved>> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    config_home
        .and_then(|dir| std::fs::read_to_string(dir.join("monitors.xml")).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<monitors version="2">
  <configuration>
    <layoutmode>logical</layoutmode>
    <logicalmonitor>
      <x>1920</x><y>0</y><scale>1</scale>
      <monitor>
        <monitorspec><connector>HDMI-1</connector><vendor>TOL</vendor></monitorspec>
        <mode><width>1920</width><height>1080</height><rate>60.000</rate></mode>
      </monitor>
    </logicalmonitor>
    <logicalmonitor>
      <x>0</x><y>0</y><scale>1</scale><primary>yes</primary>
      <monitor>
        <monitorspec><connector>eDP-1</connector></monitorspec>
        <mode><width>1920</width><height>1080</height><rate>60.052</rate></mode>
      </monitor>
    </logicalmonitor>
  </configuration>
  <configuration>
    <logicalmonitor>
      <x>0</x><y>0</y><scale>2</scale><primary>yes</primary>
      <monitor>
        <monitorspec><connector>eDP-1</connector></monitorspec>
        <mode><width>1920</width><height>1080</height><rate>60.052</rate></mode>
      </monitor>
    </logicalmonitor>
    <disabled><monitorspec><connector>DP-2</connector></monitorspec></disabled>
  </configuration>
</monitors>"#;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn active_projection_and_alternate_geometries_survive_a_file_round_trip() {
        let mut extended = parse_own("eDP-1 1920x1080@60 800,300 main scale=1.25\nDP-1 1920x1080@60 -1120,0 turn=90\n").remove(0);
        let mut external = extended.clone();
        external[0].usage = Usage::Off;
        external[0].primary = false;
        external[1].primary = true;
        external[1].x = 0;
        let mut layouts = DisplayLayouts::default();
        layouts.remember(&extended);
        layouts.remember(&external);
        replace(&mut layouts.active, &external);

        let mut reopened = DisplayLayouts::parse(&layouts.format());
        assert_eq!(reopened.active, [external.clone()]);
        assert_eq!(reopened.projections[2], [extended.clone()]);
        assert_eq!(reopened.projections[3], [external.clone()]);
        extended[0].x = 960;
        reopened.remember(&extended);
        assert_eq!(reopened.projections[2], [extended]);
        assert_eq!(reopened.projections[3], [external]);
    }

    #[test]
    fn parses_configurations() {
        let configurations = parse(SAMPLE);
        assert_eq!(configurations.len(), 2);
        assert_eq!(
            configurations[0][0],
            Saved {
                connector: "HDMI-1".into(),
                width: 1920,
                height: 1080,
                rate: 60.0,
                x: 1920,
                y: 0,
                scale: 1.0,
                primary: false,
                turn: 0,
                usage: Usage::Own,
                own: false,
            }
        );
        assert!(configurations[0][1].primary);
        assert_eq!(configurations[1].len(), 1);
        assert!(parse("").is_empty());
        assert!(parse("<configuration><logicalmonitor><x>oops").is_empty());
    }

    #[test]
    fn picks_the_configuration_for_the_connected_set() {
        let configurations = parse(SAMPLE);
        let both = pick(&configurations, &names(&["eDP-1", "HDMI-1"]));
        assert!(both.arranged);
        assert_eq!(both.get("HDMI-1").unwrap().x, 1920);

        // Saved with scaling: the mode is usable, the positions are not.
        let alone = pick(&configurations, &names(&["eDP-1"]));
        assert!(!alone.arranged);
        assert_eq!(alone.monitors.len(), 1);

        // No configuration for this set: modes only, for the monitors that are known.
        let other = pick(&configurations, &names(&["HDMI-1", "DP-5"]));
        assert!(!other.arranged);
        assert_eq!(other.monitors.len(), 1);
        assert_eq!(other.get("HDMI-1").unwrap().width, 1920);
        assert_eq!(pick(&[], &names(&["eDP-1"])), Layout::default());
    }

    #[test]
    fn own_layouts_round_trip() {
        let layout = vec![
            Saved { connector: "HDMI-1".into(), width: 1920, height: 1080, rate: 60.0, x: 0, y: 0, scale: 1.0, primary: true, turn: 0, usage: Usage::Own, own: true },
            Saved { connector: "eDP-1".into(), width: 1920, height: 1080, rate: 60.052, x: 1280, y: 0, scale: 1.5, primary: false, turn: 90, usage: Usage::Mirror, own: true },
        ];
        let alone = vec![Saved { connector: "eDP-1".into(), width: 1280, height: 720, rate: 60.0, x: 0, y: 0, scale: 1.0, primary: true, turn: 0, usage: Usage::Off, own: true }];
        let text = format_own(&[layout.clone(), alone.clone()]);
        assert_eq!(parse_own(&text), vec![layout.clone(), alone.clone()]);

        // A newer layout for the same monitors takes the older one's place.
        let mut configurations = vec![layout.clone(), alone.clone()];
        let mut changed = layout.clone();
        changed[0].width = 3840;
        replace(&mut configurations, &changed);
        assert_eq!(configurations, vec![alone, changed.clone()]);
        // And wins over GNOME's when both know the monitors.
        configurations.extend(parse(SAMPLE));
        assert_eq!(pick(&configurations, &names(&["eDP-1", "HDMI-1"])).get("HDMI-1").unwrap().width, 3840);
    }

    #[test]
    fn a_bad_line_spoils_only_its_own_layout() {
        let text = "eDP-1 1920x1080@60 0,0 main\n\nHDMI-1 huge 0,0\neDP-1 1920x1080@60 0,0\n\nDP-1 800x600@75.5 0,0 main\n";
        let configurations = parse_own(text);
        assert_eq!(configurations.len(), 2);
        assert_eq!(configurations[1][0].connector, "DP-1");
        assert_eq!(configurations[1][0].rate, 75.5);
        assert!(parse_own("").is_empty());
        assert!(parse_own("eDP-1 1920x1080@60 0,0 turn=45\n").is_empty());
        assert!(parse_own("eDP-1 1920x1080@60 0,0 sideways\n").is_empty());
    }

    #[test]
    fn translates_connector_names() {
        assert_eq!(gnome_name("HDMI-A-1"), "HDMI-1");
        assert_eq!(gnome_name("eDP-1"), "eDP-1");
        assert_eq!(gnome_name("DP-2"), "DP-2");
    }
}
