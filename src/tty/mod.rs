mod arrange;
mod board;
pub mod guard;
pub mod handover;
mod keyboard;
mod layout;
mod screen;
mod seat;

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use input::event::device::DeviceEvent;
use input::event::keyboard::{KeyState, KeyboardEventTrait};
use input::event::pointer::{Axis, ButtonState, PointerEvent, PointerScrollEvent};
use input::event::{EventTrait, KeyboardEvent};
use input::{Device, DeviceCapability, Event, Libinput};
use libseat::SeatEvent;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use thiserror::Error;
use winit::event::KeyEvent;
use winit::keyboard::ModifiersState;

use self::arrange::{Answer, Arrange};
use self::board::Question;
use self::handover::{Listener, Loan, Request};
use self::keyboard::Keyboard;
use self::layout::Layout;
use self::screen::Display;
use self::seat::Session;
use crate::AppError;
use crate::app::{App, Start, WHEEL_LINES};
use crate::config::{HandOver, Settings};
use crate::host::{Copied, Host, Waker};
use crate::keys::Towards;
use crate::render::{Gpu, Renderer};

const RETAKE_LIMIT: Duration = Duration::from_secs(10);
const RETAKE_PAUSE: Duration = Duration::from_millis(200);
const STUCK: Duration = Duration::from_secs(10);

#[derive(Error, Debug)]
pub enum TtyError {
    #[error("{0}: {1}")]
    System(&'static str, std::io::Error),
    #[error("this needs a text console. Press Ctrl+Alt+F3, log in there and run it again")]
    NotConsole,
    #[error("this console is not the one on screen")]
    NotActive,
    #[error("found no monitor to draw on")]
    NoScreen,
    #[error("could not set up the keyboard")]
    Keyboard,
    #[error("give a program to run, such as: zestterm-tty run start-hyprland")]
    NoProgram,
    #[error("zestterm kept the screens")]
    Refused,
    #[error("this shell is not inside zestterm-tty")]
    NotInside,
    #[error("the graphics card stopped answering")]
    Graphics,
    #[error("run zestterm-tty to try again")]
    Stopped,
}

struct Watchdog {
    busy_since: Arc<AtomicU64>,
    start: Instant,
}

impl Watchdog {
    fn new() -> Self {
        let busy_since = Arc::new(AtomicU64::new(0));
        let start = Instant::now();
        let seen = busy_since.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let since = seen.load(Ordering::Acquire);
                let now = start.elapsed().as_millis() as u64;
                if since != 0 && now.saturating_sub(since) > STUCK.as_millis() as u64 {
                    eprintln!("zestterm: stopped responding, giving the console back");
                    std::process::abort();
                }
            }
        });
        let watchdog = Self { busy_since, start };
        watchdog.busy();
        watchdog
    }

    fn busy(&self) {
        let now = self.start.elapsed().as_millis() as u64;
        self.busy_since.store(now.max(1), Ordering::Release);
    }

    fn idle(&self) {
        self.busy_since.store(0, Ordering::Release);
    }
}

struct Panel {
    name: String,
    app: Option<App>,
    wanted: Rc<Cell<bool>>,
}

struct Console {
    panels: Vec<Panel>,
    layout: Layout,
    arranging: Option<Arrange>,
    focus: usize,
    gpu: Gpu,
    copied: Copied,
    waker: Waker,
    session: Session,
    display: Display,
    keyboard: Keyboard,
    libinput: Libinput,
    keyboards: Vec<Device>,
    pressed: HashMap<u32, usize>,
    hovered: usize,
    pointer: (f64, f64),
    buttons: u32,
    active: bool,
    settings: Settings,
    config_error: Option<String>,
    listener: Option<Listener>,
    question: Option<Question>,
    approved: Option<Request>,
    starts: VecDeque<Start>,
    farewell: Option<String>,
}

fn open_input(session: &Session) -> Result<Libinput, TtyError> {
    let mut libinput = Libinput::new_with_udev(session.clone());
    libinput
        .udev_assign_seat(&session.name())
        .map_err(|()| TtyError::Keyboard)?;
    Ok(libinput)
}

fn on_console() -> bool {
    std::fs::read_link("/proc/self/fd/0").is_ok_and(|path| {
        path.to_str()
            .and_then(|path| path.strip_prefix("/dev/tty"))
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn console_number(code: u32) -> Option<i32> {
    match code {
        59..=68 => Some(code as i32 - 58),
        87 | 88 => Some(code as i32 - 76),
        _ => None,
    }
}

impl Console {
    fn size(&mut self, index: usize) -> Option<(u32, u32)> {
        let output = self.display.output(&self.panels.get(index)?.name)?;
        Some(output.size())
    }

    fn start(
        &mut self,
        index: usize,
        start: Start,
        config_error: Option<String>,
    ) -> Result<(), AppError> {
        let current = self.panels.iter().find_map(|panel| panel.app.as_ref());
        if let Some(app) = current {
            self.settings = app.settings.clone();
        }
        if self.arranging.is_some() {
            return Ok(());
        }
        let panel = &mut self.panels[index];
        let Some(output) = self.display.output(&panel.name) else {
            return Ok(());
        };
        let (width, height) = output.size();
        let scale = output.scale(&self.settings.config.tty);
        let settings = self.settings.clone();
        let renderer = Renderer::for_console(&self.gpu, width, height, scale, settings.clone());
        let waker = self.waker.clone();
        let copied = Some(self.copied.clone());
        let mut app = App::new(start, settings, config_error, waker, copied);
        app.start(renderer, Host::Console(panel.wanted.clone()))?;
        app.focus(index == self.focus && self.active);
        panel.app = Some(app);
        Ok(())
    }

    fn add_panels(&mut self) -> Vec<usize> {
        let mut names: Vec<String> = self
            .display
            .outputs()
            .iter()
            .map(|output| output.name().to_owned())
            .filter(|name| self.panels.iter().all(|panel| panel.name != *name))
            .collect();
        names.sort();
        let first = self.panels.len();
        for name in names {
            self.layout.add(&name);
            self.panels.push(Panel {
                name,
                app: None,
                wanted: Rc::new(Cell::new(true)),
            });
        }
        (first..self.panels.len()).collect()
    }

    fn begin_arranging(&mut self) {
        let present: Vec<arrange::Screen> = self
            .panels
            .iter()
            .filter_map(|panel| {
                let output = self.display.output(&panel.name)?;
                Some(arrange::Screen {
                    name: panel.name.clone(),
                    size: output.size(),
                    scale: output.scale(&self.settings.config.tty),
                })
            })
            .collect();
        let layout = self
            .layout
            .only(|name| present.iter().any(|screen| screen.name == name));
        let selected = self.panels[self.focus].name.clone();
        let arranging = Arrange::new(&self.gpu, &self.settings, layout, selected, present);
        self.arranging = Some(arranging);
        self.keyboard.stop_repeat();
        self.redraw_all();
    }

    fn arrange_key(&mut self, event: &KeyEvent) -> Result<(), AppError> {
        let Some(arranging) = &mut self.arranging else {
            return Ok(());
        };
        match arranging.key(event) {
            Answer::Keep => return Ok(()),
            Answer::Changed => {}
            Answer::Save => {
                self.layout.merge(&arranging.layout);
                let saved = self.layout.save();
                self.finish_arranging(saved.err())?;
            }
            Answer::Cancel => self.finish_arranging(None)?,
        }
        self.redraw_all();
        Ok(())
    }

    fn finish_arranging(&mut self, failure: Option<std::io::Error>) -> Result<(), AppError> {
        self.arranging = None;
        self.keyboard.stop_repeat();
        let message = failure.map(|error| format!("could not save the screen layout: {error}"));
        for index in 0..self.panels.len() {
            if self.panels[index].app.is_none() {
                let start = self.next_start();
                self.start(index, start, self.config_error.clone())?;
            }
        }
        let modifiers = self.keyboard.modifiers();
        if let Some(app) = &mut self.panels[self.focus].app {
            app.set_modifiers(modifiers);
            if let Some(message) = message {
                app.notify(message);
            }
        }
        Ok(())
    }

    fn fit(&mut self, index: usize) {
        let panel = &mut self.panels[index];
        panel.wanted.set(true);
        let Some(output) = self.display.output(&panel.name) else {
            return;
        };
        let (width, height) = output.size();
        let scale = output.scale(&self.settings.config.tty);
        if let Some(app) = &mut panel.app {
            if let Some(view) = &mut app.view {
                view.renderer.set_scale(scale);
                view.renderer.resize(width, height);
            }
            app.resize();
        }
    }

    fn rescan(&mut self) -> Result<(), AppError> {
        let before = self.display.outputs().len();
        if !self.display.rescan(&self.settings.config.tty) {
            self.redraw_all();
            return Ok(());
        }
        self.settle(before)
    }

    fn settle(&mut self, before: usize) -> Result<(), AppError> {
        let known = |display: &Display, panels: &[Panel]| {
            display
                .outputs()
                .iter()
                .any(|output| panels.iter().any(|panel| panel.name == output.name()))
        };
        if let Some(first) = self.display.outputs().first()
            && !known(&self.display, &self.panels)
        {
            self.panels[self.focus].name = first.name().to_owned();
            self.layout.add(first.name());
        }
        let added = self.add_panels();
        for index in 0..self.panels.len() {
            if added.contains(&index) {
                self.start(index, Start::shell(), None)?;
            } else {
                self.fit(index);
            }
        }
        if before > 0 || !added.is_empty() {
            self.leave_missing()?;
        }
        if self.arranging.is_some() {
            self.begin_arranging();
        }
        if let Some(question) = self.question.take() {
            self.consider(question.request);
        }
        Ok(())
    }

    fn redraw_all(&self) {
        for panel in &self.panels {
            panel.wanted.set(true);
        }
    }

    fn leave_missing(&mut self) -> Result<(), AppError> {
        if self.size(self.focus).is_none()
            && let Some(index) = self.nearest()
        {
            self.set_focus(index)?;
        }
        if self.size(self.hovered).is_none() {
            self.buttons = 0;
            self.warp_pointer();
        }
        Ok(())
    }

    fn nearest(&mut self) -> Option<usize> {
        (0..self.panels.len()).find(|index| self.size(*index).is_some())
    }

    fn widths(&self) -> HashMap<String, f64> {
        let outputs = self.display.outputs().iter();
        outputs
            .map(|output| (output.name().to_owned(), f64::from(output.size().0)))
            .collect()
    }

    fn neighbour(&self, from: usize, towards: Towards, at: f64) -> Option<(usize, f64)> {
        let widths = self.widths();
        let width = |name: &str| widths.get(name).copied().unwrap_or(0.0);
        let layout = self.layout.only(|name| widths.contains_key(name));
        let from = &self.panels[from].name;
        let name = layout.neighbour(from, towards, at, width)?;
        let shift = layout.left_edge(from, width) - layout.left_edge(name, width);
        let index = self.panels.iter().position(|panel| panel.name == name)?;
        Some((index, at + shift))
    }

    fn warp_pointer(&mut self) {
        if self.buttons != 0 {
            return;
        }
        if let Some((width, height)) = self.size(self.focus) {
            self.hovered = self.focus;
            self.pointer = (f64::from(width) / 2.0, f64::from(height) / 2.0);
            self.display.hide_pointer();
        }
    }

    fn set_focus(&mut self, index: usize) -> Result<(), AppError> {
        if index != self.focus {
            if let Some(app) = &mut self.panels[self.focus].app {
                app.set_modifiers(ModifiersState::empty());
                app.focus(false);
            }
            self.focus = index;
            self.keyboard.stop_repeat();
            if let Some(app) = &mut self.panels[index].app {
                app.focus(self.active);
            }
        }
        if self.panels[index].app.is_none() {
            self.start(index, Start::shell(), None)?;
        }
        let modifiers = self.keyboard.modifiers();
        if let Some(app) = &mut self.panels[index].app {
            app.set_modifiers(modifiers);
        }
        Ok(())
    }

    fn change_monitor(&mut self) -> Result<(), AppError> {
        let Some(app) = self.panels[self.focus].app.as_mut() else {
            return Ok(());
        };
        if std::mem::take(&mut app.arrange) {
            app.set_modifiers(ModifiersState::empty());
            self.begin_arranging();
            return Ok(());
        }
        let Some(towards) = app.towards.take() else {
            return Ok(());
        };
        let middle = self
            .size(self.focus)
            .map_or(0.0, |(width, _)| f64::from(width) / 2.0);
        if let Some((index, _)) = self.neighbour(self.focus, towards, middle) {
            self.set_focus(index)?;
            self.warp_pointer();
        }
        Ok(())
    }

    fn draw(&mut self) -> Result<(), AppError> {
        if !self.active {
            return Ok(());
        }
        for panel in &mut self.panels {
            let Some(output) = self.display.output(&panel.name) else {
                continue;
            };
            if !panel.wanted.get() || !output.ready() {
                continue;
            }
            panel.wanted.set(false);
            if let Some(question) = &mut self.question
                && question.screen == panel.name
            {
                let renderer = question.draw();
                if !renderer.read(|pixels, stride| output.write(pixels, stride)) {
                    return Err(TtyError::Graphics.into());
                }
            } else if let Some(arranging) = &mut self.arranging {
                let copied = arranging.draw(&panel.name).is_some_and(|renderer| {
                    renderer.read(|pixels, stride| output.write(pixels, stride))
                });
                if !copied {
                    return Err(TtyError::Graphics.into());
                }
            } else if let Some(app) = &mut panel.app {
                if !app.render() {
                    continue;
                }
                let copied = app.view.as_ref().is_some_and(|view| {
                    view.renderer
                        .read(|pixels, stride| output.write(pixels, stride))
                });
                if !copied {
                    return Err(TtyError::Graphics.into());
                }
            } else {
                output.clear();
            }
            if !self.display.show(&panel.name)? {
                panel.wanted.set(true);
            }
        }
        self.leave_missing()
    }

    fn seat_events(&mut self) -> Result<(), AppError> {
        self.session.dispatch(0)?;
        while let Some(event) = self.session.next_event() {
            let enable = matches!(event, SeatEvent::Enable);
            self.active = enable;
            if enable {
                let _ = self.libinput.resume();
                self.keyboard.reset();
                self.pressed.clear();
                self.buttons = 0;
                self.rescan()?;
                self.display.reactivate();
                self.redraw_all();
            }
            let modifiers = self.keyboard.modifiers();
            if let Some(app) = &mut self.panels[self.focus].app {
                app.set_modifiers(modifiers);
                app.focus(enable);
            }
            if !enable {
                self.libinput.suspend();
                self.keyboards.clear();
                self.session.release();
            }
        }
        Ok(())
    }

    fn wake(&mut self) -> bool {
        let mut apps: Vec<&mut App> = self
            .panels
            .iter_mut()
            .filter_map(|panel| panel.app.as_mut())
            .collect();
        let Some(ended) = apps.iter_mut().position(|app| !app.wake()) else {
            return true;
        };
        match apps[ended].farewell() {
            Ok(Some(message)) => self.farewell = Some(message),
            Ok(None) => {}
            Err(error) => self.farewell = Some(error.to_string()),
        }
        if let Some(leave) = apps[ended].leaving() {
            for app in apps {
                app.leave(leave);
            }
        }
        false
    }

    fn next_start(&mut self) -> Start {
        self.starts.pop_front().unwrap_or_else(Start::shell)
    }

    fn key(&mut self, code: u32, pressed: bool) -> Result<(), AppError> {
        let before = self.keyboard.modifiers();
        if pressed
            && before.control_key()
            && before.alt_key()
            && let Some(number) = console_number(code)
        {
            self.session.switch_to(number);
            return Ok(());
        }
        let leds = self.keyboard.leds();
        let event = self.keyboard.key(code, pressed);
        let modifiers = self.keyboard.modifiers();
        let target = if pressed {
            self.pressed.insert(code, self.focus);
            self.focus
        } else {
            self.pressed.remove(&code).unwrap_or(self.focus)
        };
        if leds != self.keyboard.leds() {
            self.update_leds();
        }
        if self.question.is_some() {
            if let Some(event) = event {
                self.answer(&event);
            }
            return Ok(());
        }
        if self.arranging.is_some() {
            return match event {
                Some(event) => self.arrange_key(&event),
                None => Ok(()),
            };
        }
        if pressed && modifiers == before && self.panels[target].app.is_none() {
            return self.set_focus(target);
        }
        if let Some(app) = &mut self.panels[target].app
            && let Some(event) = event
        {
            app.keyboard(&event);
        }
        if modifiers != before {
            if let Some(app) = &mut self.panels[self.focus].app {
                app.set_modifiers(modifiers);
            }
        } else if pressed {
            self.display.hide_pointer();
        }
        self.change_monitor()
    }

    fn update_leds(&mut self) {
        let leds = self.keyboard.leds();
        for device in &mut self.keyboards {
            device.led_update(leds);
        }
    }

    fn move_pointer(&mut self, mut x: f64, mut y: f64) {
        let Some(mut size) = self.size(self.hovered) else {
            return;
        };
        let crossed = if x < 0.0 {
            Some(Towards::Left)
        } else if x >= f64::from(size.0) {
            Some(Towards::Right)
        } else if y < 0.0 {
            Some(Towards::Up)
        } else if y >= f64::from(size.1) {
            Some(Towards::Down)
        } else {
            None
        };
        if let Some(towards) = crossed
            && self.buttons == 0
            && let Some((next, shifted)) = self.neighbour(self.hovered, towards, x)
            && let Some(entered) = self.size(next)
        {
            x = shifted;
            match towards {
                Towards::Up => y += f64::from(entered.1),
                Towards::Down => y -= f64::from(size.1),
                _ => {}
            }
            self.hovered = next;
            size = entered;
        }
        x = x.clamp(0.0, f64::from(size.0) - 1.0);
        y = y.clamp(0.0, f64::from(size.1) - 1.0);
        self.pointer = (x, y);
        let panel = &mut self.panels[self.hovered];
        self.display.move_pointer(&panel.name, self.pointer);
        if self.arranging.is_none()
            && let Some(app) = &mut panel.app
        {
            app.pointer_moved(x, y);
        }
    }

    fn scroll(&mut self, amount: f64) {
        if self.arranging.is_some() || self.question.is_some() {
            return;
        }
        if let Some(app) = &mut self.panels[self.hovered].app {
            app.scroll(amount);
        }
    }

    fn pointer(&mut self, event: PointerEvent) -> Result<(), AppError> {
        match event {
            PointerEvent::Motion(motion) => {
                let (x, y) = self.pointer;
                self.move_pointer(x + motion.dx(), y + motion.dy());
            }
            PointerEvent::MotionAbsolute(motion) => {
                if let Some((width, height)) = self.size(self.hovered) {
                    self.move_pointer(
                        motion.absolute_x_transformed(width),
                        motion.absolute_y_transformed(height),
                    );
                }
            }
            PointerEvent::Button(button) => {
                let number: u8 = match button.button() {
                    0x110 => 0,
                    0x111 => 2,
                    0x112 => 1,
                    _ => return Ok(()),
                };
                let pressed = button.button_state() == ButtonState::Pressed;
                if self.question.is_some() {
                    return Ok(());
                }
                if let Some(arranging) = &mut self.arranging {
                    if pressed {
                        arranging.select(&self.panels[self.hovered].name);
                        self.redraw_all();
                    }
                    return Ok(());
                }
                if pressed {
                    self.buttons |= 1 << number;
                    self.set_focus(self.hovered)?;
                } else {
                    self.buttons &= !(1 << number);
                }
                if let Some(app) = &mut self.panels[self.hovered].app {
                    app.pointer_button(number, pressed);
                }
            }
            PointerEvent::ScrollWheel(wheel) if wheel.has_axis(Axis::Vertical) => {
                let notches = wheel.scroll_value_v120(Axis::Vertical) / 120.0;
                self.scroll(-notches * WHEEL_LINES);
            }
            PointerEvent::ScrollFinger(finger) if finger.has_axis(Axis::Vertical) => {
                self.scroll(-finger.scroll_value(Axis::Vertical) / 16.0);
            }
            PointerEvent::ScrollContinuous(scroll) if scroll.has_axis(Axis::Vertical) => {
                self.scroll(-scroll.scroll_value(Axis::Vertical) / 16.0);
            }
            _ => {}
        }
        Ok(())
    }

    fn input_events(&mut self) -> Result<(), AppError> {
        let _ = self.libinput.dispatch();
        while let Some(event) = self.libinput.next() {
            match event {
                Event::Device(DeviceEvent::Added(added)) => {
                    let mut device = added.device();
                    if device.config_tap_finger_count() > 0 {
                        let _ = device.config_tap_set_enabled(true);
                    }
                    if device.has_capability(DeviceCapability::Pointer) {
                        let speed = self.settings.config.tty.pointer_speed.clamp(-1.0, 1.0);
                        let _ = device.config_accel_set_speed(speed);
                    }
                    if device.has_capability(DeviceCapability::Keyboard) {
                        device.led_update(self.keyboard.leds());
                        self.keyboards.push(device);
                    }
                }
                Event::Device(DeviceEvent::Removed(removed)) => {
                    let device = removed.device();
                    self.keyboards.retain(|known| *known != device);
                }
                Event::Keyboard(KeyboardEvent::Key(key)) => {
                    self.key(key.key(), key.key_state() == KeyState::Pressed)?;
                }
                Event::Pointer(event) => self.pointer(event)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn run(&mut self, wake: RawFd, watchdog: &Watchdog) -> Result<(), AppError> {
        let hotplug = udev::MonitorBuilder::new()
            .and_then(|builder| builder.match_subsystem("drm"))
            .and_then(udev::MonitorBuilder::listen)
            .ok();
        self.input_events()?;
        loop {
            if self.active
                && let Some(event) = self.keyboard.repeat()
            {
                if self.arranging.is_some() {
                    self.arrange_key(&event)?;
                } else if self.question.is_none()
                    && let Some(app) = &mut self.panels[self.focus].app
                {
                    app.keyboard(&event);
                }
                self.change_monitor()?;
            }
            let next = self
                .panels
                .iter_mut()
                .filter_map(|panel| panel.app.as_mut()?.tick())
                .min();
            self.draw()?;
            let repeat = self.keyboard.next_repeat().filter(|_| self.active);
            let deadline = [next, repeat, self.display.deadline()]
                .into_iter()
                .flatten()
                .min();
            let timeout = deadline
                .map(|at| at.saturating_duration_since(Instant::now()))
                .and_then(|left| Timespec::try_from(left).ok());
            let sockets = self
                .listener
                .as_ref()
                .filter(|_| self.active && self.arranging.is_none() && self.question.is_none())
                .map(Listener::sockets);
            let fds = [
                Some(self.session.poll_fd()?),
                Some(self.libinput.as_raw_fd()),
                self.active.then(|| self.display.poll_fd()),
                Some(wake),
                hotplug.as_ref().map(AsRawFd::as_raw_fd),
                sockets.map(|[requests, _]| requests.as_raw_fd()),
                sockets.map(|[_, seats]| seats.as_raw_fd()),
            ];
            let mut polled: Vec<PollFd<'_>> = fds
                .iter()
                .flatten()
                .map(|fd| {
                    let fd = unsafe { BorrowedFd::borrow_raw(*fd) };
                    PollFd::from_borrowed_fd(fd, PollFlags::IN)
                })
                .collect();
            watchdog.idle();
            let result = poll(&mut polled, timeout.as_ref());
            watchdog.busy();
            match result {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(error) => {
                    return Err(TtyError::System("could not wait for input", error.into()).into());
                }
            }
            let mut results = polled.iter().map(PollFd::revents);
            let mut ready = fds.map(|fd| {
                fd.and_then(|_| results.next())
                    .is_some_and(|events| !events.is_empty())
            });
            drop(polled);
            if ready[0] {
                self.seat_events()?;
                ready[2] &= self.active;
            }
            if ready[1] {
                self.input_events()?;
            }
            if ready[2] {
                self.display.finish_flips();
            }
            if ready[3] {
                let _ = rustix::io::read(unsafe { BorrowedFd::borrow_raw(wake) }, &mut [0u8; 8]);
                if !self.wake() {
                    return Ok(());
                }
            }
            if ready[4] {
                let changes = hotplug.as_ref().map_or(0, |monitor| monitor.iter().count());
                if changes > 0 && self.active {
                    self.rescan()?;
                }
            }
            if self.active
                && (ready[5] || ready[6])
                && let Some(request) = self.listener.as_ref().and_then(Listener::accept)
            {
                self.consider(request);
            }
            if let Some(request) = self.approved.take()
                && !self.hand_over(request, wake, watchdog)?
            {
                return Ok(());
            }
        }
    }

    fn consider(&mut self, request: Request) {
        let current = self.panels.iter().find_map(|panel| panel.app.as_ref());
        let settings = current.map_or(&self.settings, |app| &app.settings).clone();
        match settings.config.tty.hand_over {
            HandOver::Never if request.ask => request.refuse(),
            HandOver::Ask if request.ask => {
                let screen = self.panels[self.focus].name.clone();
                let Some(output) = self.display.output(&screen) else {
                    return request.refuse();
                };
                let (width, height) = output.size();
                let scale = output.scale(&settings.config.tty);
                let renderer =
                    Renderer::for_console(&self.gpu, width, height, scale, settings.clone());
                self.keyboard.stop_repeat();
                self.question = Some(Question {
                    screen,
                    request,
                    renderer,
                    settings,
                });
                self.redraw_all();
            }
            _ => self.approved = Some(request),
        }
    }

    fn answer(&mut self, event: &KeyEvent) {
        let Some(yes) = Question::key(event) else {
            return;
        };
        if let Some(question) = self.question.take() {
            if yes {
                self.approved = Some(question.request);
            } else {
                question.request.refuse();
            }
        }
        self.redraw_all();
    }

    fn hand_over(
        &mut self,
        request: Request,
        wake: RawFd,
        watchdog: &Watchdog,
    ) -> Result<bool, AppError> {
        if let Some(app) = &mut self.panels[self.focus].app {
            app.set_modifiers(ModifiersState::empty());
            app.focus(false);
        }
        self.active = false;
        self.display.close();
        self.libinput.suspend();
        while self.libinput.next().is_some() {}
        self.keyboards.clear();
        self.session.shut();
        let mut loan = Loan::new(request);
        let mut trying: Option<Instant> = None;
        loop {
            if loan.process().is_none() {
                if handover::on_screen() {
                    let since = *trying.get_or_insert_with(Instant::now);
                    match self.take_back() {
                        Ok(()) => break,
                        Err(error) if since.elapsed() > RETAKE_LIMIT => return Err(error),
                        Err(_) => {}
                    }
                } else {
                    trying = None;
                }
            }
            loan.hurry();
            for panel in &mut self.panels {
                if let Some(app) = &mut panel.app {
                    app.tick();
                }
            }
            let wake = unsafe { BorrowedFd::borrow_raw(wake) };
            let console = unsafe { BorrowedFd::borrow_raw(0) };
            let sockets = self.listener.as_ref().map(Listener::sockets);
            let running = loan.process().is_some();
            let fds = [
                Some(wake),
                loan.process().map(AsFd::as_fd),
                loan.client().map(AsFd::as_fd),
                (running && loan.reads_keys()).then_some(console),
                sockets.map(|[requests, _]| requests.as_fd()),
                sockets.map(|[_, seats]| seats.as_fd()),
            ];
            let mut polled: Vec<PollFd<'_>> = fds
                .iter()
                .flatten()
                .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN))
                .collect();
            let pause = if running {
                Duration::from_secs(1)
            } else {
                RETAKE_PAUSE
            };
            watchdog.idle();
            let result = poll(&mut polled, Timespec::try_from(pause).ok().as_ref());
            watchdog.busy();
            if result.is_err() {
                continue;
            }
            let mut results = polled.iter().map(PollFd::revents);
            let ready = fds.map(|fd| {
                fd.and_then(|_| results.next())
                    .is_some_and(|events| !events.is_empty())
            });
            if ready[0] {
                let _ = rustix::io::read(wake, &mut [0u8; 8]);
                if !self.wake() {
                    return Ok(false);
                }
            }
            if ready[3] {
                loan.typed();
            }
            if ready[1] {
                loan.ended();
            } else if ready[2] {
                loan.client_left();
            }
            if (ready[4] || ready[5])
                && let Some(listener) = &self.listener
            {
                listener.turn_away();
            }
        }
        Ok(true)
    }

    fn take_back(&mut self) -> Result<(), AppError> {
        let session = Session::open()?;
        let opened = Display::open(&session, &self.settings.config.tty)
            .and_then(|display| Ok((display, open_input(&session)?)));
        let (display, libinput) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                session.shut();
                return Err(error.into());
            }
        };
        self.session = session;
        self.display = display;
        self.libinput = libinput;
        self.active = true;
        self.keyboard.reset();
        self.pressed.clear();
        self.buttons = 0;
        self.settle(self.panels.len())?;
        self.set_focus(self.focus)?;
        if let Some(app) = &mut self.panels[self.focus].app {
            app.focus(true);
        }
        self.warp_pointer();
        self.redraw_all();
        Ok(())
    }
}

pub fn run(
    starts: Vec<Start>,
    arrange: bool,
    settings: Settings,
    config_error: Option<String>,
) -> Result<(), AppError> {
    if !on_console() {
        return Err(TtyError::NotConsole.into());
    }
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::abort();
    }));
    let listener = Listener::open();
    if let Some(listener) = &listener {
        let _ = crate::pty::EXTRA.set(listener.environment());
    }
    let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
        .map_err(|e| TtyError::System("could not start", e.into()))?;
    let wake = Arc::new(wake);
    let signal = wake.clone();
    let waker: Waker = Arc::new(move || {
        let _ = rustix::io::write(&*signal, &1u64.to_ne_bytes());
    });
    let keyboard = Keyboard::new(&settings.config.tty)?;
    let watchdog = Watchdog::new();
    let session = Session::open()?;
    let display = Display::open(&session, &settings.config.tty)?;
    let gpu = Gpu::open()?;
    let libinput = open_input(&session)?;
    let saved = Layout::load();
    let mut console = Console {
        panels: Vec::new(),
        layout: saved.clone().unwrap_or_default(),
        arranging: None,
        focus: 0,
        gpu,
        copied: Copied::default(),
        waker,
        session,
        display,
        keyboard,
        libinput,
        keyboards: Vec::new(),
        pressed: HashMap::new(),
        hovered: 0,
        pointer: (0.0, 0.0),
        buttons: 0,
        active: true,
        settings,
        config_error: config_error.clone(),
        listener,
        question: None,
        approved: None,
        starts: starts.into(),
        farewell: None,
    };
    console.add_panels();
    let chosen = &console.settings.config.tty.monitor;
    let largest = console.display.largest().map(|output| output.name());
    let start = console
        .panels
        .iter()
        .position(|panel| panel.name.eq_ignore_ascii_case(chosen))
        .or_else(|| {
            let mut panels = console.panels.iter();
            panels.position(|panel| Some(panel.name.as_str()) == largest)
        });
    console.focus = start.unwrap_or(0);
    console.warp_pointer();
    let only_one = matches!(
        console.starts.front(),
        Some(Start::Run { command, .. }) if !command.is_empty()
    );
    let ask = arrange || saved.is_none();
    if ask && !only_one && console.panels.len() > 1 {
        console.begin_arranging();
    } else {
        let start = console.next_start();
        console.start(console.focus, start, config_error)?;
        for index in 0..console.panels.len() {
            if !only_one && index != console.focus {
                let start = console.next_start();
                console.start(index, start, None)?;
            }
        }
    }
    let result = console.run(wake.as_raw_fd(), &watchdog);
    if let Some(message) = console.farewell.take() {
        eprintln!("zestterm: {message}");
    }
    result
}
