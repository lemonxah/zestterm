use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use zestterm_vt::CursorShape;

use crate::clock;
use crate::host::Waker;
use crate::keys::KeyMap;
use crate::theme::Theme;

pub const EXAMPLE: &str = include_str!("../config.toml");
const LONGEST_ANIMATION: u64 = 5_000;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub theme: String,
    pub prefix: Prefix,
    pub shell: Vec<String>,
    pub shell_integration: ShellIntegration,
    pub scrollback: Scrollback,
    pub window: WindowConfig,
    pub font: FontConfig,
    pub cursor: CursorConfig,
    pub animation: AnimationConfig,
    pub status: StatusConfig,
    pub sessions: SessionsConfig,
    pub selection: SelectionConfig,
    pub clipboard: ClipboardConfig,
    pub tty: TtyConfig,
    pub colors: toml::Table,
    pub keys: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Prefix(pub String);

impl Default for Prefix {
    fn default() -> Self {
        Self("ctrl+a".into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct ShellIntegration(pub bool);

impl Default for ShellIntegration {
    fn default() -> Self {
        Self(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Scrollback(pub usize);

impl Default for Scrollback {
    fn default() -> Self {
        Self(10_000)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowConfig {
    pub opacity: f32,
    pub blur: bool,
    pub padding: f32,
    pub decorations: bool,
    pub width: f64,
    pub height: f64,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            blur: false,
            padding: 6.0,
            decorations: true,
            width: 960.0,
            height: 600.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FontConfig {
    pub family: String,
    pub size: f32,
    pub line_height: f32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: String::new(),
            size: 11.0,
            line_height: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Shape {
    Line,
    Block,
    Underline,
}

impl From<Shape> for CursorShape {
    fn from(shape: Shape) -> Self {
        match shape {
            Shape::Line => Self::Bar,
            Shape::Block => Self::Block,
            Shape::Underline => Self::Underline,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CursorConfig {
    pub shape: Shape,
    pub blink: bool,
    pub blink_interval: u64,
    pub thickness: f32,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            shape: Shape::Line,
            blink: true,
            blink_interval: 500,
            thickness: 2.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnimationConfig {
    pub enabled: bool,
    pub cursor_trail: u64,
    pub cursor_trail_start: usize,
    pub cursor_fade: u64,
    pub scroll: u64,
    pub pane_focus: u64,
    pub bell: u64,
    pub pictures: bool,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cursor_trail: 400,
            cursor_trail_start: 2,
            cursor_fade: 200,
            scroll: 200,
            pane_focus: 250,
            bell: 0,
            pictures: true,
        }
    }
}

impl AnimationConfig {
    pub fn time(&self, setting: u64) -> Duration {
        Duration::from_millis(if self.enabled { setting } else { 0 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Segment {
    Mode,
    Tabs,
    Session,
    Directory,
    Git,
    Process,
    Title,
    Pending,
    Search,
    Scroll,
    Size,
    User,
    Host,
    Date,
    Clock,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DirectoryStyle {
    Home,
    Full,
    Name,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StatusConfig {
    pub enabled: bool,
    pub position: Position,
    pub left: Vec<Segment>,
    pub right: Vec<Segment>,
    pub clock_format: String,
    pub date_format: String,
    pub text: String,
    pub directory_style: DirectoryStyle,
    pub git_counts: bool,
    pub single_tab: bool,
}

impl Default for StatusConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            position: Position::Bottom,
            left: vec![
                Segment::Mode,
                Segment::Tabs,
                Segment::Directory,
                Segment::Git,
            ],
            right: vec![
                Segment::Pending,
                Segment::Search,
                Segment::Scroll,
                Segment::Process,
                Segment::Size,
            ],
            clock_format: "%H:%M".into(),
            date_format: "%a %d %b".into(),
            text: String::new(),
            directory_style: DirectoryStyle::Home,
            git_counts: true,
            single_tab: false,
        }
    }
}

impl StatusConfig {
    pub fn next_change(&self) -> Option<Duration> {
        let shown: Vec<&str> = [
            (Segment::Clock, &self.clock_format),
            (Segment::Date, &self.date_format),
        ]
        .into_iter()
        .filter(|(segment, _)| self.shows(*segment))
        .map(|(_, format)| format.as_str())
        .collect();
        (!shown.is_empty()).then(|| clock::until_change(&shown))
    }

    pub fn shows(&self, segment: Segment) -> bool {
        self.enabled && self.left.iter().chain(&self.right).any(|s| *s == segment)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnClose {
    End,
    Detach,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionsConfig {
    pub enabled: bool,
    pub on_close: OnClose,
    pub keep_lost: u64,
}

impl Default for SessionsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            on_close: OnClose::End,
            keep_lost: 60,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SelectionConfig {
    pub copy_on_select: bool,
    pub leave_vi_mode_on_yank: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardConfig {
    pub programs_can_write: bool,
    pub programs_can_read: bool,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            programs_can_write: true,
            programs_can_read: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandOver {
    Ask,
    Always,
    Never,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(not(feature = "tty"), allow(dead_code))]
pub struct TtyConfig {
    pub monitor: String,
    pub scale: f32,
    pub keyboard_layout: String,
    pub repeat_delay: u64,
    pub repeat_rate: u64,
    pub pointer_speed: f64,
    pub hand_over: HandOver,
}

impl Default for TtyConfig {
    fn default() -> Self {
        Self {
            monitor: String::new(),
            scale: 0.0,
            keyboard_layout: String::new(),
            repeat_delay: 400,
            repeat_rate: 30,
            pointer_speed: 0.0,
            hand_over: HandOver::Ask,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub config: Config,
    pub theme: Theme,
    pub keys: KeyMap,
}

fn directory() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(base.join("zestterm"))
}

fn first_line(error: &toml::de::Error, text: &str) -> String {
    let line = error
        .span()
        .and_then(|span| text.get(..span.start))
        .map(|before| before.matches('\n').count() + 1);
    let message = error.message().lines().next().unwrap_or("invalid");
    match line {
        Some(line) => format!("line {line}: {message}"),
        None => message.to_owned(),
    }
}

fn parse_config(text: &str) -> Result<(Config, KeyMap), String> {
    let mut config: Config = toml::from_str(text).map_err(|e| first_line(&e, text))?;
    let keys = KeyMap::new(&config.prefix.0, &config.keys)?;
    config.window.opacity = config.window.opacity.clamp(0.0, 1.0);
    config.window.padding = config.window.padding.clamp(0.0, 500.0);
    config.window.width = config.window.width.clamp(100.0, 16_000.0);
    config.window.height = config.window.height.clamp(60.0, 16_000.0);
    config.font.size = config.font.size.clamp(4.0, 144.0);
    config.font.line_height = config.font.line_height.clamp(0.5, 4.0);
    config.cursor.thickness = config.cursor.thickness.clamp(0.5, 20.0);
    config.cursor.blink_interval = config.cursor.blink_interval.clamp(50, 60_000);
    let animation = &mut config.animation;
    for time in [
        &mut animation.cursor_trail,
        &mut animation.scroll,
        &mut animation.pane_focus,
        &mut animation.bell,
    ] {
        *time = (*time).min(LONGEST_ANIMATION);
    }
    animation.cursor_fade = animation.cursor_fade.min(config.cursor.blink_interval);
    Ok((config, keys))
}

fn load_theme(config: &Config, directory: &Path) -> Result<Theme, String> {
    let mut theme = Theme::default();
    if !config.theme.is_empty() {
        let name = format!("themes/{}.toml", config.theme);
        let text = fs::read_to_string(directory.join(&name)).map_err(|e| format!("{name}: {e}"))?;
        let table: toml::Table =
            toml::from_str(&text).map_err(|e| format!("{name} {}", first_line(&e, &text)))?;
        theme.apply(&table).map_err(|e| format!("{name}: {e}"))?;
    }
    theme
        .apply(&config.colors)
        .map_err(|e| format!("config.toml: {e}"))?;
    Ok(theme)
}

impl Settings {
    pub fn builtin() -> Self {
        Self {
            config: Config::default(),
            theme: Theme::default(),
            keys: KeyMap::new(&Prefix::default().0, &BTreeMap::new())
                .expect("built-in keys are valid"),
        }
    }

    pub fn load(previous: &Self) -> (Self, Option<String>) {
        match directory() {
            Some(directory) => Self::load_from(&directory, previous),
            None => (previous.clone(), None),
        }
    }

    fn load_from(directory: &Path, previous: &Self) -> (Self, Option<String>) {
        let text = match fs::read_to_string(directory.join("config.toml")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return (previous.clone(), Some(format!("config.toml: {e}"))),
        };
        let (config, keys) = match parse_config(&text) {
            Ok(parsed) => parsed,
            Err(e) => return (previous.clone(), Some(format!("config.toml {e}"))),
        };
        let (theme, error) = match load_theme(&config, directory) {
            Ok(theme) => (theme, None),
            Err(e) => (previous.theme.clone(), Some(e)),
        };
        let settings = Self {
            config,
            theme,
            keys,
        };
        (settings, error)
    }
}

pub struct Watch {
    watcher: Option<RecommendedWatcher>,
    changed: Arc<AtomicBool>,
    watched: HashSet<PathBuf>,
}

impl Watch {
    pub fn new(waker: Waker) -> Self {
        let changed = Arc::new(AtomicBool::new(false));
        let flag = changed.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|e| !e.kind.is_access()) {
                flag.store(true, Ordering::Release);
                waker();
            }
        })
        .ok();
        let mut watch = Self {
            watcher,
            changed,
            watched: HashSet::new(),
        };
        watch.refresh("");
        watch
    }

    pub fn refresh(&mut self, theme: &str) {
        let (Some(watcher), Some(directory)) = (&mut self.watcher, directory()) else {
            return;
        };
        let themes = directory.join("themes");
        let links = [
            directory.join("config.toml"),
            themes.join(format!("{theme}.toml")),
        ];
        let targets = links
            .iter()
            .filter_map(|link| fs::canonicalize(link).ok()?.parent().map(Path::to_owned));
        for path in [directory.clone(), themes].into_iter().chain(targets) {
            if path.is_dir()
                && !self.watched.contains(&path)
                && watcher.watch(&path, RecursiveMode::NonRecursive).is_ok()
            {
                self.watched.insert(path);
            }
        }
    }

    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_spells_out_the_defaults() {
        let (config, _) = parse_config(EXAMPLE).unwrap();
        assert_eq!(config, Config::default());
        let (empty, _) = parse_config("").unwrap();
        assert_eq!(empty, Config::default());
    }

    #[test]
    fn mistakes_name_the_line() {
        let error = parse_config("theme = \"x\"\n[window]\nopacty = 1\n").unwrap_err();
        assert!(error.starts_with("line 3"), "{error}");
        assert!(error.contains("opacty"), "{error}");
    }

    #[test]
    fn animation_times_are_limited_and_can_be_switched_off() {
        let (config, _) =
            parse_config("[animation]\nscroll = 90000\ncursor_fade = 900\nbell = 100").unwrap();
        let animation = config.animation;
        assert_eq!(animation.scroll, LONGEST_ANIMATION);
        assert_eq!(animation.cursor_fade, config.cursor.blink_interval);
        assert_eq!(animation.time(animation.bell), Duration::from_millis(100));
        let (config, _) = parse_config("[animation]\nenabled = false").unwrap();
        assert_eq!(config.animation.time(400), Duration::ZERO);
    }

    #[test]
    fn colours_override_the_theme() {
        let (config, _) =
            parse_config("[colors]\ncolor1 = \"#010203\"\nstatus_background = \"#11223344\"")
                .unwrap();
        let theme = load_theme(&config, Path::new("/nonexistent")).unwrap();
        assert_eq!(theme.palette[1], [1, 2, 3, 255]);
        assert_eq!(theme.status_background, [0x11, 0x22, 0x33, 0x44]);
        for bad in [
            "color16 = \"#000000\"",
            "cursor = \"red\"",
            "nope = \"#000000\"",
        ] {
            let (config, _) = parse_config(&format!("[colors]\n{bad}")).unwrap();
            assert!(load_theme(&config, Path::new("/nonexistent")).is_err());
        }
    }

    #[test]
    fn a_missing_theme_keeps_the_rest_of_the_config() {
        let directory = std::env::temp_dir().join(format!("zestterm-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("config.toml"),
            "theme = \"gone\"\n[font]\nsize = 20.0\n",
        )
        .unwrap();
        let (settings, error) = Settings::load_from(&directory, &Settings::builtin());
        fs::remove_dir_all(&directory).unwrap();
        assert_eq!(settings.config.font.size, 20.0);
        assert!(error.unwrap().contains("themes/gone.toml"));
    }
}
