mod font;
mod input;
mod pty;
mod render;
mod theme;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::error::{CreateWindowError, EventLoopError};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId};
use zestterm_vt::{MouseMode, Terminal};

use crate::input::MouseAction;
use crate::pty::{PtyError, Session};
use crate::render::{RenderError, Renderer};

const SCROLLBACK: usize = 10_000;
const SYNC_TIMEOUT: Duration = Duration::from_millis(150);
const WHEEL_LINES: f64 = 3.0;

#[derive(Error, Debug)]
enum AppError {
    #[error("event loop: {0}")]
    EventLoop(#[from] EventLoopError),
    #[error("could not open a window: {0}")]
    Window(#[from] CreateWindowError),
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Pty(#[from] PtyError),
}

struct View {
    renderer: Renderer,
    session: Session,
    window: Arc<dyn Window>,
}

struct App {
    command: Vec<String>,
    proxy: EventLoopProxy,
    view: Option<View>,
    error: Rc<RefCell<Option<AppError>>>,
    modifiers: ModifiersState,
    focused: bool,
    title: String,
    sync_since: Option<Instant>,
    cell: (usize, usize),
    button: Option<u8>,
    wheel: f64,
}

impl App {
    fn open(&self, event_loop: &dyn ActiveEventLoop) -> Result<View, AppError> {
        let attributes = WindowAttributes::default()
            .with_title("zestterm")
            .with_surface_size(LogicalSize::new(960.0, 600.0));
        let window: Arc<dyn Window> = event_loop.create_window(with_app_id(attributes))?.into();
        let renderer = Renderer::new(event_loop, window.clone())?;
        let size = renderer.grid_size();
        let mut terminal = Terminal::new(size.cols, size.rows, SCROLLBACK);
        terminal.set_pixel_size(size.width, size.height);
        terminal.set_default_colors(theme::FOREGROUND, theme::BACKGROUND);
        let session = Session::start(&self.command, terminal, size, self.proxy.clone())?;
        Ok(View {
            renderer,
            session,
            window,
        })
    }

    fn redraw(&self) {
        if let Some(view) = &self.view {
            view.window.request_redraw();
        }
    }

    fn render(&mut self) {
        let Some(view) = self.view.as_mut() else {
            return;
        };
        let title = {
            let mut terminal = view.session.terminal();
            if terminal.modes().synchronized {
                let since = *self.sync_since.get_or_insert_with(Instant::now);
                if since.elapsed() < SYNC_TIMEOUT {
                    return;
                }
                terminal.end_synchronized();
            }
            self.sync_since = None;
            view.renderer.build(&terminal, self.focused);
            terminal.title().to_owned()
        };
        view.renderer.draw();
        if title != self.title {
            view.window
                .set_title(if title.is_empty() { "zestterm" } else { &title });
            self.title = title;
        }
    }

    fn resize(&mut self) {
        if let Some(view) = self.view.as_mut() {
            view.session.resize(view.renderer.grid_size());
            view.window.request_redraw();
        }
    }

    fn key(&mut self, event: &KeyEvent) {
        let Some(view) = &self.view else { return };
        let key = event.logical_key.as_ref();
        let mut terminal = view.session.terminal();
        if self.modifiers.shift_key() && !terminal.on_alternate_screen() {
            let page = terminal.rows() as isize - 1;
            let lines = match key {
                Key::Named(NamedKey::PageUp) => Some(page),
                Key::Named(NamedKey::PageDown) => Some(-page),
                _ => None,
            };
            if let Some(lines) = lines {
                terminal.scroll_view(lines);
                view.window.request_redraw();
                return;
            }
        }
        let modes = terminal.modes();
        if let Some(bytes) = input::encode_key(key, event.text.as_deref(), self.modifiers, modes) {
            if terminal.scroll_offset() > 0 {
                terminal.scroll_to_bottom();
                view.window.request_redraw();
            }
            drop(terminal);
            view.session.write(bytes);
        }
    }

    fn mouse(&mut self, button: u8, action: MouseAction) {
        let Some(view) = &self.view else { return };
        let modes = view.session.terminal().modes();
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
            view.session.write(bytes);
        }
    }

    fn scroll(&mut self, delta: MouseScrollDelta) {
        let Some(view) = &self.view else { return };
        self.wheel += match delta {
            MouseScrollDelta::LineDelta(_, y) => f64::from(y) * WHEEL_LINES,
            MouseScrollDelta::PixelDelta(p) => p.y / 16.0,
            _ => 0.0,
        };
        let lines = self.wheel.trunc();
        self.wheel -= lines;
        let lines = lines as isize;
        if lines == 0 {
            return;
        }
        let mut terminal = view.session.terminal();
        let modes = terminal.modes();
        if modes.mouse != MouseMode::Off {
            drop(terminal);
            let button = if lines > 0 { 64 } else { 65 };
            for _ in 0..lines.unsigned_abs().div_ceil(WHEEL_LINES as usize) {
                self.mouse(button, MouseAction::Press);
            }
        } else if terminal.on_alternate_screen() {
            drop(terminal);
            if modes.alternate_scroll {
                let arrow = match (modes.app_cursor, lines > 0) {
                    (true, true) => "\x1bOA",
                    (true, false) => "\x1bOB",
                    (false, true) => "\x1b[A",
                    (false, false) => "\x1b[B",
                };
                view.session
                    .write(arrow.repeat(lines.unsigned_abs()).into_bytes());
            }
        } else {
            terminal.scroll_view(lines);
            view.window.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        match self.open(event_loop) {
            Ok(view) => {
                self.view = Some(view);
                self.redraw();
            }
            Err(error) => {
                *self.error.borrow_mut() = Some(error);
                event_loop.exit();
            }
        }
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Some(view) = &self.view else { return };
        if view.session.closed() {
            event_loop.exit();
        } else if view.session.take_dirty() {
            view.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let flow = match self.sync_since {
            Some(since) if since.elapsed() >= SYNC_TIMEOUT => {
                self.redraw();
                ControlFlow::Wait
            }
            Some(since) => ControlFlow::WaitUntil(since + SYNC_TIMEOUT),
            None => ControlFlow::Wait,
        };
        event_loop.set_control_flow(flow);
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.render(),
            WindowEvent::SurfaceResized(size) => {
                if let Some(view) = self.view.as_mut() {
                    view.renderer.resize(size.width, size.height);
                }
                self.resize();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(view) = self.view.as_mut() {
                    view.renderer.set_scale(scale_factor as f32);
                }
                self.resize();
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if let Some(view) = &self.view
                    && view.session.terminal().modes().focus_events
                {
                    let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
                    view.session.write(report.to_vec());
                }
                self.redraw();
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event);
            }
            WindowEvent::PointerMoved { position, .. } => {
                let Some(view) = &self.view else { return };
                let cell = view.renderer.cell_at(position.x, position.y);
                if cell != self.cell {
                    self.cell = cell;
                    self.mouse(self.button.unwrap_or(3), MouseAction::Move);
                }
            }
            WindowEvent::PointerButton { state, button, .. } => {
                let button = match button.mouse_button() {
                    Some(MouseButton::Left) => 0,
                    Some(MouseButton::Middle) => 1,
                    Some(MouseButton::Right) => 2,
                    _ => return,
                };
                if state == ElementState::Pressed {
                    self.button = Some(button);
                    self.mouse(button, MouseAction::Press);
                } else {
                    self.button = None;
                    self.mouse(button, MouseAction::Release);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => self.scroll(delta),
            _ => {}
        }
    }
}

#[cfg(target_os = "linux")]
fn with_app_id(attributes: WindowAttributes) -> WindowAttributes {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        attributes.with_platform_attributes(Box::new(
            winit::platform::wayland::WindowAttributesWayland::default()
                .with_name("zestterm", "zestterm"),
        ))
    } else {
        attributes.with_platform_attributes(Box::new(
            winit::platform::x11::WindowAttributesX11::default().with_name("zestterm", "zestterm"),
        ))
    }
}

#[cfg(not(target_os = "linux"))]
fn with_app_id(attributes: WindowAttributes) -> WindowAttributes {
    attributes
}

fn main() -> Result<(), AppError> {
    let mut command: Vec<String> = std::env::args().skip(1).collect();
    if command.first().is_some_and(|a| a == "-e") {
        command.remove(0);
    }
    let event_loop = EventLoop::new()?;
    let error = Rc::new(RefCell::new(None));
    let app = App {
        command,
        proxy: event_loop.create_proxy(),
        view: None,
        error: error.clone(),
        modifiers: ModifiersState::empty(),
        focused: true,
        title: String::new(),
        sync_since: None,
        cell: (0, 0),
        button: None,
        wheel: 0.0,
    };
    event_loop.run_app(Box::new(app))?;
    let error = error.take();
    error.map_or(Ok(()), Err)
}
