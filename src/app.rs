use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind, SetExtLinux};
use winit::cursor::CursorIcon;
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey, PhysicalKey};
use zestterm_vt::{Event, MouseMode, Selection, Terminal, ViAction, clipboard_reply};

use crate::AppError;
use crate::animate::{self, FRAME, Focus, Motion, SHORTEST_FRAME};
use crate::config::{OnClose, Segment, Settings, Watch};
use crate::git::Git;
use crate::host::{Copied, Host, Waker};
use crate::input::{self, KeyAction, KeyInput, MouseAction};
use crate::keys::{self, Action, Chord, Found, Towards};
use crate::layout::{Axis, Divider, Rect, Tab, Tabs, neighbour};
use crate::link::{Gone, Link};
use crate::pane::{CellAt, Pane};
use crate::process;
use crate::pty::{GridSize, Launch, PtyError};
use crate::render::{Frame, Renderer, Scene};
#[cfg(target_os = "linux")]
use crate::restart;
use crate::session::Session;
use crate::sessions::{self, SessionError};
use crate::status::{self, TabLabel};
use crate::wire::Request;

const RELOAD_DELAY: Duration = Duration::from_millis(60);
const COMPACT_DELAY: Duration = Duration::from_secs(1);
const CLICK_TIME: Duration = Duration::from_millis(400);
const REPEAT_TIME: Duration = Duration::from_millis(700);
const LONGEST_NAME: usize = 40;
const SMALLEST_PANE: (usize, usize) = (6, 2);
const RESIZE_CELLS: (f32, f32) = (4.0, 2.0);
const DIVIDER_REACH: f32 = 4.0;
pub const WHEEL_LINES: f64 = 3.0;

pub enum Start {
    Run {
        command: Vec<String>,
        name: Option<String>,
    },
    Attach(String),
}

impl Start {
    pub fn shell() -> Self {
        Self::Run {
            command: Vec::new(),
            name: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    End,
    Detach,
}

pub struct View {
    pub renderer: Renderer,
    pub host: Host,
}

struct Click {
    at: Instant,
    pane: u32,
    cell: CellAt,
    count: u8,
}

enum Drag {
    Text(u32),
    Divider(Divider),
}

enum Prompt {
    Rename(String),
    Close(u32, String),
}

struct Hovered {
    pane: u32,
    uri: String,
    span: Selection,
}

pub struct App {
    start: Option<Start>,
    pub settings: Settings,
    watch: Watch,
    reload_at: Option<Instant>,
    config_error: Option<String>,
    notice: Option<String>,
    clipboard: Option<Clipboard>,
    panes: BTreeMap<u32, Pane>,
    tabs: Tabs,
    next_pane: u32,
    uses: u64,
    link: Option<Link>,
    saved: Vec<u8>,
    leave: Option<Leave>,
    gone: Option<Gone>,
    prompt: Option<Prompt>,
    waiting: Option<Chord>,
    repeat_until: Option<Instant>,
    drag: Option<Drag>,
    hovered: Option<Hovered>,
    click: Option<Click>,
    blink_from: Instant,
    blinking: bool,
    blink_at: Instant,
    motion: Motion,
    moving_until: Option<Instant>,
    picture_at: Option<Instant>,
    drawn_at: Instant,
    waker: Waker,
    git: Git,
    copied: Option<Copied>,
    pub towards: Option<Towards>,
    pub arrange: bool,
    pub view: Option<View>,
    modifiers: ModifiersState,
    focused: bool,
    title: String,
    compact_at: Option<Instant>,
    clock_at: Option<Instant>,
    held: HashSet<PhysicalKey>,
    under: Option<u32>,
    cell: CellAt,
    pointer: (f64, f64),
    icon: CursorIcon,
    button: Option<(u32, u8)>,
    wheel: f64,
}

impl App {
    pub fn new(
        start: Start,
        settings: Settings,
        config_error: Option<String>,
        waker: Waker,
        copied: Option<Copied>,
    ) -> Self {
        let mut watch = Watch::new(waker.clone());
        watch.refresh(&settings.config.theme);
        Self {
            start: Some(start),
            settings,
            watch,
            reload_at: None,
            config_error,
            notice: None,
            clipboard: None,
            panes: BTreeMap::new(),
            tabs: Tabs::default(),
            next_pane: 1,
            uses: 0,
            link: None,
            saved: Vec::new(),
            leave: None,
            gone: None,
            prompt: None,
            waiting: None,
            repeat_until: None,
            drag: None,
            hovered: None,
            click: None,
            blink_from: Instant::now(),
            blinking: false,
            blink_at: Instant::now(),
            motion: Motion::default(),
            moving_until: None,
            picture_at: None,
            drawn_at: Instant::now(),
            git: Git::new(waker.clone()),
            waker,
            copied,
            towards: None,
            arrange: false,
            view: None,
            modifiers: ModifiersState::empty(),
            focused: true,
            title: String::new(),
            compact_at: None,
            clock_at: None,
            held: HashSet::new(),
            under: None,
            cell: (0, 0),
            pointer: (0.0, 0.0),
            icon: CursorIcon::Default,
            button: None,
            wheel: 0.0,
        }
    }

    pub fn start(&mut self, renderer: Renderer, host: Host) -> Result<(), AppError> {
        let size = renderer.grid_size(renderer.area());
        self.view = Some(View { renderer, host });
        match self.start.take().unwrap_or_else(Start::shell) {
            Start::Attach(name) => {
                let (link, restored) = sessions::attach(&name, self.waker.clone())?;
                let ids: Vec<u32> = restored.panes.iter().map(|(id, _)| *id).collect();
                if ids.is_empty() {
                    return Err(SessionError::Unknown(name).into());
                }
                self.tabs = Tabs::restore(&restored.layout, &ids);
                self.next_pane = restored.next;
                self.link = Some(link);
                for (id, session) in restored.panes {
                    session.set_colors(self.settings.theme.colors());
                    session.set_scrollback(self.settings.config.scrollback.0);
                    self.panes.insert(id, Pane::new(session));
                }
            }
            Start::Run { command, name } => {
                let config = &self.settings.config;
                if config.sessions.enabled && self.copied.is_none() {
                    let keep = config.sessions.keep_lost;
                    match sessions::start(name.as_deref(), keep, self.waker.clone()) {
                        Ok((link, _)) => self.link = Some(link),
                        Err(error) => {
                            self.notice = Some(format!("detaching will not work: {error}"));
                        }
                    }
                }
                let program = if command.is_empty() {
                    config.shell.clone()
                } else {
                    command
                };
                let id = self.open(&program, None, size)?;
                self.tabs.list.push(Tab::new(id));
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(name) = self.link.as_ref().and_then(Link::name) {
            restart::offer(name);
        }
        self.lay_out();
        Ok(())
    }

    fn open(
        &mut self,
        program: &[String],
        directory: Option<PathBuf>,
        size: GridSize,
    ) -> Result<u32, PtyError> {
        let scrollback = self.settings.config.scrollback.0;
        let colors = self.settings.theme.colors();
        let mut terminal = Terminal::new(size.cols, size.rows, scrollback);
        terminal.set_pixel_size(size.width, size.height);
        terminal.set_colors(colors);
        let mut launch = Launch::new(program, directory);
        if self.settings.config.shell_integration.0 {
            launch.integrate();
        }
        let id = self.next_pane;
        self.next_pane += 1;
        let session = match &self.link {
            Some(link) => link.open(id, launch, terminal, size, (scrollback, colors))?,
            None => Session::local(&launch, terminal, size, self.waker.clone())?,
        };
        self.panes.insert(id, Pane::new(session));
        Ok(id)
    }

    fn active(&self) -> Option<u32> {
        self.tabs.tab().map(|tab| tab.active)
    }

    fn pane(&self) -> Option<&Pane> {
        self.panes.get(&self.active()?)
    }

    fn pane_mut(&mut self) -> Option<&mut Pane> {
        self.panes.get_mut(&self.active()?)
    }

    fn shown(&self) -> Vec<(u32, Rect)> {
        let (Some(view), Some(tab)) = (&self.view, self.tabs.tab()) else {
            return Vec::new();
        };
        tab.rects(view.renderer.area(), view.renderer.line())
    }

    fn lay_out(&mut self) {
        for (id, rect) in self.shown() {
            if let (Some(view), Some(pane)) = (&self.view, self.panes.get_mut(&id)) {
                pane.place(rect, view.renderer.grid_size(rect));
            }
        }
        if let Some(link) = &self.link {
            let layout = self.tabs.save();
            if layout != self.saved {
                link.save(layout.clone());
                self.saved = layout;
            }
        }
        self.redraw();
    }

    fn compact(&self) {
        const WORTH_TRIMMING: usize = 200;
        let panes = self.panes.values();
        let count: usize = panes.map(|pane| pane.session.terminal().compact()).sum();
        if count > WORTH_TRIMMING {
            process::give_back_memory();
        }
    }

    fn redraw(&self) {
        if let Some(view) = &self.view {
            view.host.request_redraw();
        }
    }

    fn tab_labels(&self) -> Vec<TabLabel> {
        let list = &self.tabs.list;
        if let [only] = &list[..]
            && !only.zoomed
            && only.name.is_none()
            && !self.settings.config.status.single_tab
        {
            return Vec::new();
        }
        list.iter()
            .enumerate()
            .map(|(index, tab)| {
                let running = || {
                    let session = &self.panes.get(&tab.active)?.session;
                    process::name(session.foreground().unwrap_or(session.shell()))
                };
                TabLabel {
                    name: tab.name.clone().or_else(running).unwrap_or_default(),
                    current: index == self.tabs.current,
                    zoomed: tab.zoomed,
                    bell: tab.bell,
                }
            })
            .collect()
    }

    fn blink(&self, now: Instant) -> animate::Blink {
        let config = &self.settings.config;
        let fade = config.animation.time(config.animation.cursor_fade);
        let interval = Duration::from_millis(config.cursor.blink_interval);
        let elapsed = now.saturating_duration_since(self.blink_from);
        animate::blink(elapsed, interval, fade)
    }

    pub fn render(&mut self) -> bool {
        let now = Instant::now();
        let shown = self.shown();
        let Some(active) = self.active() else {
            return false;
        };
        for (id, _) in &shown {
            if let Some(pane) = self.panes.get_mut(id)
                && !pane.settle(now, &self.settings.config.animation)
            {
                return false;
            }
        }
        let animation = &self.settings.config.animation;
        self.picture_at = if animation.enabled && animation.pictures {
            let panes = shown.iter().filter_map(|(id, _)| self.panes.get(id));
            panes
                .filter_map(|pane| pane.session.terminal().animate(now))
                .min()
        } else {
            None
        };
        let labels = if self.settings.config.status.shows(Segment::Tabs) {
            self.tab_labels()
        } else {
            Vec::new()
        };
        let foreground = self.pane().and_then(|pane| pane.session.foreground());
        let directory = foreground.and_then(process::directory);
        if self.settings.config.status.shows(Segment::Git) {
            self.git.visit(directory.as_deref());
        } else {
            self.git.forget();
        }
        let prompt = self.prompt.as_ref().map(|prompt| match prompt {
            Prompt::Rename(name) => format!("rename tab: {name}▏"),
            Prompt::Close(_, program) => format!("{program} is running. Close it? y/n"),
        });
        let blink = self.blink(now);
        let (Some(view), Some(tab)) = (self.view.as_mut(), self.tabs.tab()) else {
            return false;
        };
        let locked: Vec<_> = shown
            .iter()
            .filter_map(|(id, area)| {
                let pane = self.panes.get(id)?;
                Some((*id, *area, pane, pane.session.terminal()))
            })
            .collect();
        let Some((_, active_area, pane, terminal)) = locked.iter().find(|(id, ..)| *id == active)
        else {
            return false;
        };
        let config = &self.settings.config;
        let blinks = terminal.modes().cursor_blink.unwrap_or(config.cursor.blink);
        self.blinking = blinks && self.focused && pane.vi.is_none() && terminal.cursor().is_some();
        let searching = pane.vi.as_ref().is_some_and(|vi| vi.prompt().is_some());
        let status = (config.status.enabled || searching || prompt.is_some()).then(|| {
            status::Context {
                config: &config.status,
                theme: &self.settings.theme,
                terminal,
                vi: pane.vi.as_ref(),
                foreground,
                directory: directory.as_deref(),
                git: self.git.repository(),
                tabs: &labels,
                session: self.link.as_ref().and_then(Link::name),
                prefix: self.waiting.is_some(),
                prompt: prompt.as_deref(),
                error: self.config_error.as_deref(),
                notice: self.notice.as_deref(),
            }
            .build()
        });
        let animation = &config.animation;
        let mut frames: Vec<Frame> = locked
            .iter()
            .map(|(id, area, pane, terminal)| {
                let focused = self.focused && *id == active;
                let has_cursor = *id == active && (focused || self.copied.is_none());
                Frame {
                    terminal,
                    area: *area,
                    focused,
                    cursor: match (has_cursor, self.blinking) {
                        (true, true) => blink.opacity,
                        (true, false) => 1.0,
                        _ => 0.0,
                    },
                    trail: None,
                    lag: pane.lag,
                    flash: pane.flash(now, animation),
                    vi: pane.vi.as_ref(),
                    selection: pane.selected(),
                    link: self
                        .hovered
                        .as_ref()
                        .filter(|hovered| hovered.pane == *id)
                        .map(|hovered| hovered.span),
                }
            })
            .collect();
        let dividers: Vec<Rect> = tab
            .dividers(view.renderer.area(), view.renderer.line())
            .into_iter()
            .map(|divider| divider.rect)
            .collect();
        let focus = Focus {
            tab: self.tabs.current,
            window: view.renderer.area(),
            cell: view.renderer.cell_size(),
            pane: active,
            area: *active_area,
        };
        let split = (frames.len() > 1).then_some(*active_area);
        let mut front = frames.iter_mut().find(|frame| frame.focused);
        let caret = front.as_ref().and_then(|f| view.renderer.caret_rect(f));
        let still = front.as_ref().is_none_or(|frame| frame.lag == 0.0);
        let (trail, border) = self
            .motion
            .follow(now, focus, (caret, still), split, animation);
        if let Some(frame) = &mut front {
            frame.trail = trail;
        }
        view.renderer.build(&Scene {
            frames: &frames,
            dividers: &dividers,
            active: border,
            status,
        });
        let title = terminal.title().to_owned();
        drop(frames);
        drop(locked);
        view.renderer.draw();
        let panes = shown
            .iter()
            .filter_map(|(id, _)| self.panes.get(id)?.moves_until(animation));
        self.moving_until = panes.max().max(self.motion.end()).filter(|at| *at > now);
        self.drawn_at = now;
        self.clock_at = self.settings.config.status.next_change().map(|t| now + t);
        if title != self.title {
            view.host
                .set_title(if title.is_empty() { "zestterm" } else { &title });
            self.title = title;
        }
        true
    }

    pub fn resize(&mut self) {
        self.lay_out();
    }

    fn reload(&mut self) {
        let (settings, error) = Settings::load(&self.settings);
        self.watch.refresh(&settings.config.theme);
        if let Some(error) = &error {
            eprintln!("zestterm: {error}");
        }
        self.config_error = error;
        let old = std::mem::replace(&mut self.settings, settings);
        if let Some(view) = self.view.as_mut()
            && old != self.settings
        {
            let window = &self.settings.config.window;
            view.host.configure(window, &old.config.window);
            for pane in self.panes.values() {
                pane.session.set_colors(self.settings.theme.colors());
                pane.session
                    .set_scrollback(self.settings.config.scrollback.0);
            }
            view.renderer.configure(self.settings.clone());
            self.waiting = None;
            self.lay_out();
        }
        self.redraw();
    }

    fn clipboard(&mut self) -> Option<&mut Clipboard> {
        if self.clipboard.is_none() {
            match Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(error) => self.notice = Some(format!("clipboard: {error}")),
            }
        }
        self.clipboard.as_mut()
    }

    fn copy(&mut self, text: String, kind: LinuxClipboardKind) {
        if text.is_empty() {
            return;
        }
        if let Some(copied) = &mut self.copied {
            copied.borrow_mut()[usize::from(matches!(kind, LinuxClipboardKind::Primary))] = text;
            return;
        }
        let Some(clipboard) = self.clipboard() else {
            return;
        };
        if let Err(error) = clipboard.set().clipboard(kind).text(text) {
            self.notice = Some(format!("could not copy: {error}"));
        }
    }

    fn copied(&mut self, kind: LinuxClipboardKind) -> Result<String, arboard::Error> {
        if let Some(copied) = &self.copied {
            let primary = matches!(kind, LinuxClipboardKind::Primary);
            return Ok(copied.borrow()[usize::from(primary)].clone());
        }
        self.clipboard()
            .ok_or(arboard::Error::ContentNotAvailable)?
            .get()
            .clipboard(kind)
            .text()
    }

    fn paste(&mut self, kind: LinuxClipboardKind) {
        let text = match self.copied(kind) {
            Ok(text) => text,
            Err(arboard::Error::ContentNotAvailable) => return,
            Err(error) => {
                self.notice = Some(format!("could not paste: {error}"));
                return;
            }
        };
        if text.is_empty() {
            return;
        }
        if let Some(pane) = self.pane_mut() {
            pane.leave_vi();
            let bracketed = pane.session.terminal().modes().bracketed_paste;
            pane.send(input::encode_paste(&text, bracketed));
        }
    }

    fn answer_clipboard(&mut self, id: u32, primary: bool) {
        let kind = if primary {
            LinuxClipboardKind::Primary
        } else {
            LinuxClipboardKind::Clipboard
        };
        let text = self.copied(kind).unwrap_or_default();
        if let Some(pane) = self.panes.get(&id) {
            pane.session.write(clipboard_reply(primary, &text));
        }
    }

    fn report_focus(&self, id: Option<u32>, focused: bool) {
        if let Some(pane) = id.and_then(|id| self.panes.get(&id))
            && pane.session.terminal().modes().focus_events
        {
            let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
            pane.session.write(report.to_vec());
        }
    }

    fn activate(&mut self, id: u32) {
        let before = self.active();
        let Some(index) = self.tabs.holding(id) else {
            return;
        };
        self.uses += 1;
        self.tabs.current = index;
        let tab = &mut self.tabs.list[index];
        if tab.active != id {
            tab.active = id;
            tab.zoomed = false;
        }
        tab.bell = false;
        tab.used = self.uses;
        if self.focused && before != Some(id) {
            self.report_focus(before, false);
            self.report_focus(Some(id), true);
        }
        self.blink_from = Instant::now();
        self.lay_out();
    }

    fn go_to_tab(&mut self, index: usize) {
        if let Some(tab) = self.tabs.list.get(index) {
            self.activate(tab.active);
        }
    }

    fn new_pane(&mut self, axis: Option<Axis>) {
        let (Some(view), Some(tab)) = (&self.view, self.tabs.tab()) else {
            return;
        };
        let (area, line) = (view.renderer.area(), view.renderer.line());
        let active = tab.active;
        let size = match axis {
            None => view.renderer.grid_size(area),
            Some(axis) => {
                let mut root = tab.root.clone();
                root.split(active, axis, self.next_pane);
                let sizes = root.rects(area, line).into_iter().filter_map(|(id, rect)| {
                    let size = view.renderer.grid_size(rect);
                    (id == active || id == self.next_pane).then_some(size)
                });
                let sizes: Vec<GridSize> = sizes.collect();
                let fits =
                    |size: &GridSize| size.cols >= SMALLEST_PANE.0 && size.rows >= SMALLEST_PANE.1;
                match sizes.last() {
                    Some(size) if sizes.iter().all(fits) => *size,
                    _ => {
                        self.notice = Some("there is no room for another pane".into());
                        return;
                    }
                }
            }
        };
        let directory = self.pane().and_then(|pane| {
            let running = pane.session.foreground().and_then(process::directory);
            running.or_else(|| process::directory(pane.session.shell()))
        });
        let shell = self.settings.config.shell.clone();
        match self.open(&shell, directory, size) {
            Ok(id) => {
                match (axis, self.tabs.tab_mut()) {
                    (Some(axis), Some(tab)) => {
                        tab.root.split(active, axis, id);
                        tab.zoomed = false;
                    }
                    _ => self.tabs.list.push(Tab::new(id)),
                }
                self.activate(id);
            }
            Err(error) => self.notice = Some(error.to_string()),
        }
    }

    fn remove(&mut self, id: u32) {
        let before = self.active();
        if let Some(pane) = self.panes.remove(&id) {
            pane.session.close();
        }
        self.tabs.remove(id);
        if matches!(self.drag, Some(Drag::Text(pane)) if pane == id)
            || matches!(self.drag, Some(Drag::Divider(_)))
        {
            self.drag = None;
        }
        if matches!(self.prompt, Some(Prompt::Close(pane, _)) if pane == id) {
            self.prompt = None;
        }
        self.hovered = self.hovered.take().filter(|hovered| hovered.pane != id);
        self.button = self.button.filter(|(pane, _)| *pane != id);
        self.under = self.under.filter(|pane| *pane != id);
        match self.active() {
            None => {
                self.leave = Some(Leave::End);
                (self.waker)();
            }
            Some(active) if Some(active) != before => self.activate(active),
            Some(_) => self.lay_out(),
        }
    }

    fn close_pane(&mut self) {
        let (Some(id), Some(pane)) = (self.active(), self.pane()) else {
            return;
        };
        let shell = pane.session.shell();
        match pane.session.foreground().filter(|pid| *pid != shell) {
            Some(running) => {
                let program = process::name(running).unwrap_or_else(|| "a program".into());
                self.prompt = Some(Prompt::Close(id, program));
            }
            None => self.remove(id),
        }
    }

    fn move_focus(&mut self, towards: Towards) {
        let (Some(view), Some(tab)) = (&self.view, self.tabs.tab()) else {
            return;
        };
        let rects = tab.root.rects(view.renderer.area(), view.renderer.line());
        if let Some(id) = neighbour(&rects, tab.active, towards) {
            self.activate(id);
        }
    }

    fn resize_pane(&mut self, towards: Towards) {
        let Some(view) = &self.view else { return };
        let (area, line) = (view.renderer.area(), view.renderer.line());
        let (width, height) = view.renderer.cell_size();
        let by = match towards {
            Towards::Up | Towards::Down => RESIZE_CELLS.1 * height,
            _ => RESIZE_CELLS.0 * width,
        };
        if let Some(tab) = self.tabs.tab_mut() {
            tab.zoomed = false;
            tab.root.resize(tab.active, towards, by, area, line);
        }
        self.lay_out();
    }

    fn move_tab(&mut self, towards: Towards) {
        let from = self.tabs.current;
        let to = match towards {
            Towards::Left => from.checked_sub(1),
            _ => Some(from + 1).filter(|to| *to < self.tabs.list.len()),
        };
        if let Some(to) = to {
            self.tabs.list.swap(from, to);
            self.tabs.current = to;
            self.lay_out();
        }
    }

    fn pane_to_tab(&mut self) {
        let Some(id) = self.active() else { return };
        let Some(tab) = self.tabs.tab_mut() else {
            return;
        };
        if let Some(rest) = tab.clone().without(id) {
            *tab = rest;
            self.tabs.list.push(Tab::new(id));
            self.activate(id);
        }
    }

    fn detach(&mut self) {
        if self.link.as_ref().is_some_and(|link| link.name().is_some()) {
            self.leave = Some(Leave::Detach);
            (self.waker)();
        } else {
            let who = if self.copied.is_some() {
                "zestterm-tty"
            } else {
                "this window"
            };
            self.notice = Some(format!("{who} cannot detach"));
        }
    }

    pub fn close(&mut self) {
        let detach = self.settings.config.sessions.on_close == OnClose::Detach;
        self.leave(if detach { Leave::Detach } else { Leave::End });
    }

    fn leave(&mut self, leave: Leave) {
        self.leave.get_or_insert(leave);
    }

    pub fn farewell(&self) -> Result<Option<String>, SessionError> {
        match (
            self.gone,
            self.leave,
            self.link.as_ref().and_then(Link::name),
        ) {
            (Some(Gone::Lost), ..) => Err(SessionError::Lost),
            (Some(Gone::Taken), ..) => Ok(Some("the session was opened somewhere else".into())),
            (None, Some(Leave::Detach), Some(name)) => Ok(Some(format!(
                "detached. Get it back with: zestterm --attach {name}"
            ))),
            _ => Ok(None),
        }
    }

    fn scroll_action(&self, action: &Action) -> Option<isize> {
        let page = self.pane()?.session.terminal().rows() as isize - 1;
        Some(match action {
            Action::ScrollUp => 1,
            Action::ScrollDown => -1,
            Action::ScrollPageUp => page,
            Action::ScrollPageDown => -page,
            Action::ScrollTop => isize::MAX / 2,
            Action::ScrollBottom => isize::MIN / 2,
            _ => return None,
        })
    }

    fn act(&mut self, action: Action) -> bool {
        if let Some(lines) = self.scroll_action(&action) {
            let Some(pane) = self.pane_mut() else {
                return false;
            };
            if pane.alternate {
                return false;
            }
            pane.scroll_by(lines);
            return true;
        }
        let zoom = match action {
            Action::FontBigger => Some(Some(1.1)),
            Action::FontSmaller => Some(Some(1.0 / 1.1)),
            Action::FontReset => Some(None),
            _ => None,
        };
        if let (Some(zoom), Some(view)) = (zoom, &mut self.view) {
            view.renderer.set_zoom(zoom);
            self.lay_out();
            return true;
        }
        let tabs = self.tabs.list.len();
        let current = self.tabs.current;
        match action {
            Action::Copy => {
                if let Some(text) = self.pane().and_then(Pane::selected_text) {
                    self.copy(text, LinuxClipboardKind::Clipboard);
                }
            }
            Action::Paste => self.paste(LinuxClipboardKind::Clipboard),
            Action::PasteSelection => self.paste(LinuxClipboardKind::Primary),
            Action::ViMode => {
                if let Some(pane) = self.pane_mut() {
                    if pane.vi.is_some() {
                        pane.leave_vi();
                    } else {
                        pane.enter_vi();
                    }
                }
            }
            Action::Search => {
                if let Some(pane) = self.pane_mut() {
                    pane.enter_vi();
                    if let Some(vi) = &mut pane.vi {
                        vi.start_search(false);
                    }
                }
            }
            Action::ToggleStatus => {
                self.settings.config.status.enabled ^= true;
                if let Some(view) = &mut self.view {
                    view.renderer.configure(self.settings.clone());
                }
                self.lay_out();
            }
            Action::Monitor(_) | Action::ArrangeMonitors if self.copied.is_none() => return false,
            Action::Monitor(towards) => self.towards = Some(towards),
            Action::ArrangeMonitors => self.arrange = true,
            Action::NewTab => self.new_pane(None),
            Action::NextTab => self.go_to_tab((current + 1) % tabs.max(1)),
            Action::PreviousTab => self.go_to_tab((current + tabs.max(1) - 1) % tabs.max(1)),
            Action::LastTab => {
                if let Some(index) = self.tabs.latest_other(Some(current)) {
                    self.go_to_tab(index);
                }
            }
            Action::Tab(number) => self.go_to_tab(number - 1),
            Action::MoveTab(towards) => self.move_tab(towards),
            Action::RenameTab => {
                let name = self.tabs.tab().and_then(|tab| tab.name.clone());
                self.prompt = Some(Prompt::Rename(name.unwrap_or_default()));
            }
            Action::Split(axis) => self.new_pane(Some(axis)),
            Action::Focus(towards) => self.move_focus(towards),
            Action::Resize(towards) => self.resize_pane(towards),
            Action::Zoom => {
                if let Some(tab) = self.tabs.tab_mut() {
                    tab.zoomed = !tab.zoomed && tab.root.panes().len() > 1;
                }
                self.lay_out();
            }
            Action::ClosePane => self.close_pane(),
            Action::PaneToTab => self.pane_to_tab(),
            Action::Detach => self.detach(),
            Action::Send(bytes) => match self.pane_mut() {
                Some(pane) if pane.vi.is_none() => pane.send(bytes),
                _ => return false,
            },
            _ => return false,
        }
        true
    }

    fn prompt_key(&mut self, key: &Key<&str>) {
        let plain = !self.modifiers.control_key() && !self.modifiers.alt_key();
        self.prompt = match (self.prompt.take(), key) {
            (None, _) | (_, Key::Named(NamedKey::Escape)) => None,
            (Some(Prompt::Rename(name)), Key::Named(NamedKey::Enter)) => {
                if let Some(tab) = self.tabs.tab_mut() {
                    let name = name.trim();
                    tab.name = (!name.is_empty()).then(|| name.to_owned());
                }
                self.lay_out();
                None
            }
            (Some(Prompt::Rename(mut name)), key) => {
                match key {
                    Key::Named(NamedKey::Backspace) => {
                        name.pop();
                    }
                    Key::Character(text) if plain => {
                        let room = LONGEST_NAME.saturating_sub(name.chars().count());
                        name.extend(text.chars().filter(|c| !c.is_control()).take(room));
                    }
                    _ => {}
                }
                Some(Prompt::Rename(name))
            }
            (Some(Prompt::Close(id, _)), key) => {
                let yes = matches!(key, Key::Character(text) if text.eq_ignore_ascii_case("y"))
                    || matches!(key, Key::Named(NamedKey::Enter));
                if yes {
                    self.remove(id);
                }
                None
            }
        };
    }

    fn lookup(&mut self, key: &Key<&str>) -> (Found, Option<Chord>) {
        let first = self.waiting.take();
        let keys = &self.settings.keys;
        let Some(until) = self.repeat_until.take() else {
            return (keys.find(first.as_ref(), key, self.modifiers), first);
        };
        if Instant::now() < until {
            let found = keys.find(first.as_ref(), key, self.modifiers);
            if matches!(found, Found::Action(Action::Resize(_))) {
                return (found, first);
            }
        }
        (keys.find(None, key, self.modifiers), None)
    }

    fn press(&mut self, event: &KeyEvent) {
        let key = event.logical_key.as_ref();
        self.blink_from = Instant::now();
        self.redraw();
        if matches!(key, Key::Named(named) if input::is_modifier(named)) {
            let busy = self.waiting.is_some() || self.prompt.is_some();
            if !busy && self.pane().is_some_and(|pane| pane.vi.is_none()) {
                self.encode_key(event);
            }
            return;
        }
        self.notice = None;
        if self.prompt.is_some() {
            self.prompt_key(&key);
            if self.prompt.is_none() {
                self.held.insert(event.physical_key);
            }
            return;
        }
        let in_vi = self.pane().is_some_and(|pane| pane.vi.is_some());
        let (found, first) = self.lookup(&key);
        match found {
            Found::Wait(chord) => {
                self.waiting = Some(chord);
                self.held.insert(event.physical_key);
                return;
            }
            Found::Action(action) => {
                let resizes = matches!(action, Action::Resize(_));
                let repeats = action.repeats() && (first.is_none() || resizes);
                if self.act(action) || first.is_some() {
                    if !repeats {
                        self.held.insert(event.physical_key);
                    }
                    if first.is_some() && resizes {
                        self.waiting = first;
                        self.repeat_until = Some(Instant::now() + REPEAT_TIME);
                    }
                    return;
                }
            }
            Found::Nothing if first.is_some() => {
                self.held.insert(event.physical_key);
                return;
            }
            Found::Literal => {
                self.held.insert(event.physical_key);
            }
            Found::Nothing => {}
        }
        if in_vi {
            self.vi_key(&key);
            if self.pane().is_none_or(|pane| pane.vi.is_none()) {
                self.held.insert(event.physical_key);
            }
        } else {
            self.encode_key(event);
        }
    }

    fn encode_key(&mut self, event: &KeyEvent) {
        let modifiers = self.modifiers;
        let Some(pane) = self.pane_mut() else { return };
        let (modes, flags) = {
            let terminal = pane.session.terminal();
            (terminal.modes(), terminal.keyboard_flags())
        };
        let action = match (event.state, event.repeat) {
            (ElementState::Released, _) => KeyAction::Release,
            (_, true) => KeyAction::Repeat,
            _ => KeyAction::Press,
        };
        let input = KeyInput {
            key: event.logical_key.as_ref(),
            plain: match event.key_without_modifiers.as_ref() {
                Key::Character(text) => text.chars().next(),
                _ => None,
            },
            layout: input::layout_char(event.physical_key),
            text: event.text.as_deref(),
            modifiers,
            action,
            right: event.location == KeyLocation::Right,
        };
        if let Some(bytes) = input::encode(&input, modes, flags) {
            if matches!(input.key, Key::Named(named) if input::is_modifier(named))
                || action == KeyAction::Release
            {
                pane.session.write(bytes);
            } else {
                pane.send(bytes);
            }
        }
    }

    fn handle_events(&mut self, id: u32, visible: bool) {
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let events = pane.session.terminal().take_events();
        if visible
            && events.iter().any(|event| matches!(event, Event::Bell))
            && let Some(pane) = self.panes.get_mut(&id)
            && pane.ring(Instant::now(), &self.settings.config.animation)
        {
            self.redraw();
        }
        for event in events {
            match event {
                Event::Copy { primary, text } => {
                    let kind = if primary {
                        LinuxClipboardKind::Primary
                    } else {
                        LinuxClipboardKind::Clipboard
                    };
                    if self.settings.config.clipboard.programs_can_write {
                        self.copy(text, kind);
                    }
                }
                Event::ReadClipboard { primary } => {
                    if self.settings.config.clipboard.programs_can_read {
                        self.answer_clipboard(id, primary);
                    }
                }
                Event::LineEdited(done) => {
                    if !done {
                        self.notice = Some("the command line changed, nothing was edited".into());
                    }
                    if let Some(pane) = self.panes.get_mut(&id) {
                        pane.edit_done();
                    }
                    self.run_vi_keys(id);
                }
                _ if self.focused && visible => {}
                Event::Bell => {
                    if !visible && let Some(index) = self.tabs.holding(id) {
                        self.tabs.list[index].bell = true;
                        self.redraw();
                    }
                    if !self.focused
                        && let Some(view) = &self.view
                    {
                        view.host.request_attention();
                    }
                }
                Event::Notify { title, body } => {
                    let title = if title.is_empty() { "zestterm" } else { &title };
                    run_detached("notify-send", &["-a", "zestterm", "--", title, &body]);
                }
            }
        }
    }

    fn set_icon(&mut self, icon: CursorIcon) {
        if icon != self.icon {
            self.icon = icon;
            if let Some(view) = &self.view {
                view.host.set_pointer(icon);
            }
        }
    }

    fn update_link(&mut self) {
        let found = self
            .under
            .filter(|_| self.modifiers.control_key() && self.drag.is_none())
            .and_then(|id| {
                let (uri, span) = self.panes.get(&id)?.link_at(self.cell)?;
                Some(Hovered {
                    pane: id,
                    uri,
                    span,
                })
            });
        let same = match (&found, &self.hovered) {
            (Some(new), Some(old)) => new.pane == old.pane && new.span == old.span,
            (None, None) => true,
            _ => false,
        };
        let changed = !same;
        self.hovered = found;
        if changed {
            self.redraw();
        }
        let icon = match (&self.hovered, self.divider_under()) {
            (Some(_), _) => CursorIcon::Pointer,
            (None, Some(divider)) if divider.axis == Axis::Across => CursorIcon::ColResize,
            (None, Some(_)) => CursorIcon::RowResize,
            (None, None) => CursorIcon::Default,
        };
        self.set_icon(icon);
    }

    fn vi_key(&mut self, key: &Key<&str>) {
        let Some(key) = keys::vi_key(key, self.modifiers) else {
            return;
        };
        let Some(id) = self.active() else { return };
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.queue(key);
        }
        self.run_vi_keys(id);
    }

    fn run_vi_keys(&mut self, id: u32) {
        while let Some(action) = self.panes.get_mut(&id).and_then(Pane::next_action) {
            self.vi_action(id, action);
            self.redraw();
        }
    }

    fn vi_action(&mut self, id: u32, action: ViAction) {
        let Some(pane) = self.panes.get_mut(&id) else {
            return;
        };
        match action {
            ViAction::None | ViAction::Edit { .. } => {}
            ViAction::Refused(reason) => self.notice = Some(reason),
            ViAction::Exit => pane.leave_vi(),
            ViAction::Yank(text) => {
                let lines = text.lines().count();
                self.notice = Some(match lines {
                    0 | 1 => format!("copied {} characters", text.trim_end().chars().count()),
                    lines => format!("copied {lines} lines"),
                });
                self.copy(text, LinuxClipboardKind::Clipboard);
                if self.settings.config.selection.leave_vi_mode_on_yank
                    && let Some(pane) = self.panes.get_mut(&id)
                {
                    pane.leave_vi();
                }
            }
        }
    }

    fn start_drag(&mut self, id: u32) {
        let count = match &self.click {
            Some(click)
                if click.at.elapsed() < CLICK_TIME
                    && (click.pane, click.cell) == (id, self.cell) =>
            {
                click.count % 3 + 1
            }
            _ => 1,
        };
        self.click = Some(Click {
            at: Instant::now(),
            pane: id,
            cell: self.cell,
            count,
        });
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.start_selection(self.cell, count);
            self.drag = Some(Drag::Text(id));
        }
        self.redraw();
    }

    fn drag_text(&mut self, id: u32, y: f64) {
        let block = self.modifiers.alt_key();
        let (Some(view), Some(pane), Some(click)) =
            (&self.view, self.panes.get_mut(&id), &self.click)
        else {
            return;
        };
        let outside = view.renderer.lines_outside(pane.area, y);
        pane.extend_selection(self.cell, (click.cell, click.count), outside, block);
        self.redraw();
    }

    fn end_drag(&mut self, id: u32) {
        let Some(text) = self.panes.get(&id).and_then(|pane| {
            let selection = pane.selection?;
            Some(selection.text(&pane.session.terminal()))
        }) else {
            return;
        };
        if self.settings.config.selection.copy_on_select {
            self.copy(text.clone(), LinuxClipboardKind::Clipboard);
        }
        self.copy(text, LinuxClipboardKind::Primary);
    }

    fn reports_mouse(&self, id: u32) -> bool {
        !self.modifiers.shift_key()
            && self
                .panes
                .get(&id)
                .is_some_and(|pane| pane.session.terminal().modes().mouse != MouseMode::Off)
    }

    fn mouse(&self, id: u32, button: u8, action: MouseAction) {
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let modes = pane.session.terminal().modes();
        let wanted = match action {
            MouseAction::Press | MouseAction::Release => modes.mouse != MouseMode::Off,
            MouseAction::Move => match modes.mouse {
                MouseMode::Motion => true,
                MouseMode::Drag => self.button.is_some(),
                _ => false,
            },
        };
        if !wanted {
            return;
        }
        let (col, row) = self.cell;
        let report = input::encode_mouse(button, action, col, row, self.modifiers, modes.mouse_sgr);
        if let Some(bytes) = report {
            pane.session.write(bytes);
        }
    }

    pub fn scroll(&mut self, amount: f64) {
        self.wheel += amount;
        let lines = self.wheel.trunc();
        self.wheel -= lines;
        let lines = lines as isize;
        let Some(id) = self.under.or(self.active()).filter(|_| lines != 0) else {
            return;
        };
        let Some(pane) = self.panes.get_mut(&id) else {
            return;
        };
        let (modes, alternate) = {
            let terminal = pane.session.terminal();
            (terminal.modes(), terminal.on_alternate_screen())
        };
        if modes.mouse != MouseMode::Off && !self.modifiers.shift_key() {
            let button = if lines > 0 { 64 } else { 65 };
            for _ in 0..lines.unsigned_abs().div_ceil(WHEEL_LINES as usize) {
                self.mouse(id, button, MouseAction::Press);
            }
        } else if alternate {
            if modes.alternate_scroll {
                let arrow = match (modes.app_cursor, lines > 0) {
                    (true, true) => "\x1bOA",
                    (true, false) => "\x1bOB",
                    (false, true) => "\x1b[A",
                    (false, false) => "\x1b[B",
                };
                pane.session
                    .write(arrow.repeat(lines.unsigned_abs()).into_bytes());
            }
        } else {
            pane.scroll_by(lines);
            self.redraw();
        }
    }

    fn open_link(&mut self, uri: String) {
        if self.copied.is_some() {
            self.notice = Some("copied the link".into());
            self.copy(uri, LinuxClipboardKind::Clipboard);
            self.redraw();
        } else {
            run_detached("xdg-open", &[&uri]);
        }
    }

    pub fn wake(&mut self) -> bool {
        if self.watch.take_changed() {
            self.reload_at = Some(Instant::now() + RELOAD_DELAY);
        }
        let git_changed = self.git.collect();
        if self.view.is_none() {
            return true;
        }
        if git_changed {
            self.redraw();
        }
        if self.leave.is_none() {
            self.gone = self.link.as_ref().and_then(Link::gone);
        }
        if self.leave.is_some() || self.gone.is_some() {
            return false;
        }
        let closed: Vec<u32> = self
            .panes
            .iter()
            .filter(|(_, pane)| pane.session.closed())
            .map(|(id, _)| *id)
            .collect();
        for id in closed {
            self.remove(id);
        }
        if self.leave.is_some() {
            return false;
        }
        let visible: Vec<u32> = self.shown().into_iter().map(|(id, _)| id).collect();
        let dirty: Vec<u32> = self
            .panes
            .iter()
            .filter(|(_, pane)| pane.session.take_dirty())
            .map(|(id, _)| *id)
            .collect();
        for id in dirty {
            let now = Instant::now();
            self.compact_at = Some(now + COMPACT_DELAY);
            if self.active() == Some(id) {
                self.blink_from = now;
                self.git.touch();
            }
            let visible = visible.contains(&id);
            if visible {
                self.redraw();
            }
            self.handle_events(id, visible);
        }
        true
    }

    pub fn tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.reload_at.is_some_and(|at| now >= at) {
            self.reload_at = None;
            self.reload();
        }
        if self.compact_at.is_some_and(|at| now >= at) {
            self.compact_at = None;
            self.compact();
        }
        if self.repeat_until.is_some_and(|at| now >= at) {
            self.repeat_until = None;
            self.waiting = None;
            self.redraw();
        }
        if self.clock_at.is_some_and(|at| now >= at) {
            self.clock_at = None;
            self.redraw();
        }
        if self.picture_at.is_some_and(|at| now >= at) {
            self.picture_at = None;
            self.redraw();
        }
        let late: Vec<u32> = self
            .panes
            .iter()
            .filter(|(_, pane)| pane.edited_until().is_some_and(|at| now >= at))
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            if let Some(pane) = self.panes.get_mut(&id) {
                pane.edit_done();
            }
            self.run_vi_keys(id);
            self.redraw();
        }
        let edits = self.panes.values().filter_map(Pane::edited_until).min();
        let sync = self
            .shown()
            .iter()
            .filter_map(|(id, _)| self.panes.get(id)?.sync_deadline())
            .min();
        if sync.is_some_and(|at| now >= at) {
            self.redraw();
        }
        let blink = self.blinking.then(|| {
            if now >= self.blink_at {
                self.redraw();
                self.blink_at = now + self.blink(now).wait;
            }
            self.blink_at
        });
        let moving = self.moving_until.is_some_and(|until| now < until + FRAME);
        let motion = moving.then(|| {
            let next = self.drawn_at + SHORTEST_FRAME;
            if now < next {
                return next;
            }
            self.redraw();
            now + FRAME
        });
        [
            self.reload_at,
            self.compact_at,
            self.repeat_until,
            self.clock_at,
            self.picture_at,
            edits,
            self.git.tick(now),
            sync.filter(|at| *at > now),
            blink,
            motion,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn set_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
        self.update_link();
    }

    #[cfg_attr(not(feature = "tty"), allow(dead_code))]
    pub fn notify(&mut self, message: String) {
        self.notice = Some(message);
        self.redraw();
    }

    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        self.blink_from = Instant::now();
        if focused {
            self.git.touch();
        } else {
            self.waiting = None;
            self.repeat_until = None;
        }
        self.report_focus(self.active(), focused);
        self.redraw();
    }

    pub fn keyboard(&mut self, event: &KeyEvent) {
        let key = event.physical_key;
        if event.state == ElementState::Pressed {
            if self.held.contains(&key) {
                if event.repeat {
                    return;
                }
                self.held.remove(&key);
            }
            self.press(event);
        } else if !self.held.remove(&key)
            && self.prompt.is_none()
            && self.pane().is_some_and(|pane| pane.vi.is_none())
        {
            self.encode_key(event);
        }
    }

    fn divider_under(&self) -> Option<Divider> {
        let (view, tab) = (self.view.as_ref()?, self.tabs.tab()?);
        let line = view.renderer.line();
        let (x, y) = (self.pointer.0 as f32, self.pointer.1 as f32);
        tab.dividers(view.renderer.area(), line)
            .into_iter()
            .find(|divider| divider.rect.grown(DIVIDER_REACH * line).contains(x, y))
    }

    pub fn pointer_moved(&mut self, x: f64, y: f64) {
        self.pointer = (x, y);
        if let Some(Drag::Divider(divider)) = &self.drag {
            let to = match divider.axis {
                Axis::Across => x as f32,
                Axis::Down => y as f32,
            };
            let line = self.view.as_ref().map_or(1.0, |view| view.renderer.line());
            if let Some(tab) = self.tabs.tab_mut() {
                tab.root.move_divider(divider, to, line);
            }
            self.lay_out();
            return;
        }
        let captured = match self.drag {
            Some(Drag::Text(id)) => Some(id),
            _ => self.button.map(|(id, _)| id),
        };
        let under = captured.or_else(|| {
            let mut shown = self.shown().into_iter();
            let hit = shown.find(|(_, area)| area.contains(x as f32, y as f32));
            hit.map(|(id, _)| id)
        });
        let before = (self.under, self.cell);
        self.under = under;
        if let (Some(view), Some(pane)) = (&self.view, under.and_then(|id| self.panes.get(&id))) {
            self.cell = view.renderer.cell_at(pane.area, x, y);
        }
        if let Some(Drag::Text(id)) = self.drag {
            self.drag_text(id, y);
            return;
        }
        let moved = before != (self.under, self.cell);
        if moved
            || self
                .tabs
                .tab()
                .is_some_and(|tab| tab.root.panes().len() > 1)
        {
            self.update_link();
        }
        if let Some(id) = under.filter(|_| moved) {
            let button = self.button.map_or(3, |(_, button)| button);
            self.mouse(id, button, MouseAction::Move);
        }
    }

    fn press_button(&mut self, button: u8) {
        if button == 0 {
            let (x, y) = self.pointer;
            let tab = self
                .view
                .as_ref()
                .and_then(|view| view.renderer.tab_at(x, y));
            if let Some(tab) = tab {
                self.go_to_tab(tab);
                return;
            }
            if let Some(hovered) = &self.hovered {
                let uri = hovered.uri.clone();
                self.open_link(uri);
                return;
            }
            if let Some(divider) = self.divider_under() {
                self.drag = Some(Drag::Divider(divider));
                return;
            }
        }
        let Some(id) = self.under else { return };
        if self.active() != Some(id) {
            self.activate(id);
        }
        if self.reports_mouse(id) {
            self.button = Some((id, button));
            self.mouse(id, button, MouseAction::Press);
        } else {
            match button {
                0 => self.start_drag(id),
                1 => self.paste(LinuxClipboardKind::Primary),
                _ => {}
            }
        }
    }

    pub fn pointer_button(&mut self, button: u8, pressed: bool) {
        if pressed {
            self.press_button(button);
        } else if button == 0
            && let Some(drag) = self.drag.take()
        {
            if let Drag::Text(id) = drag {
                self.end_drag(id);
            }
        } else if let Some((id, _)) = self.button.take() {
            self.mouse(id, button, MouseAction::Release);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let (Some(leave), Some(link)) = (self.leave, self.link.take()) {
            let detach = leave == Leave::Detach && link.name().is_some();
            link.finish(if detach {
                Request::Detach
            } else {
                Request::End
            });
        }
    }
}

fn run_detached(program: &str, args: &[&str]) {
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}
