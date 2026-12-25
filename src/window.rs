use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::AppError;
use crate::app::{App, Start, WHEEL_LINES};
use crate::config::Settings;
use crate::host::Host;
use crate::render::Renderer;

struct Desktop {
    app: App,
    error: Rc<RefCell<Option<AppError>>>,
}

impl Desktop {
    fn open(&mut self, event_loop: &dyn ActiveEventLoop) -> Result<(), AppError> {
        let config = &self.app.settings.config.window;
        let attributes = WindowAttributes::default()
            .with_title("zestterm")
            .with_transparent(config.opacity < 1.0)
            .with_blur(config.blur)
            .with_decorations(config.decorations)
            .with_surface_size(LogicalSize::new(config.width, config.height));
        let window: Arc<dyn Window> = event_loop.create_window(with_app_id(attributes))?.into();
        let settings = self.app.settings.clone();
        let renderer = Renderer::for_window(event_loop, window.clone(), settings)?;
        self.app.start(renderer, Host::Window(window))?;
        Ok(())
    }
}

impl Desktop {
    fn leave(&self, event_loop: &dyn ActiveEventLoop) {
        match self.app.farewell() {
            Ok(Some(message)) => eprintln!("zestterm: {message}"),
            Ok(None) => {}
            Err(error) => *self.error.borrow_mut() = Some(error.into()),
        }
        event_loop.exit();
    }
}

impl ApplicationHandler for Desktop {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.app.view.is_none()
            && let Err(error) = self.open(event_loop)
        {
            *self.error.borrow_mut() = Some(error);
            event_loop.exit();
        }
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        if !self.app.wake() {
            self.leave(event_loop);
        }
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let next = self.app.tick();
        let flow = next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        event_loop.set_control_flow(flow);
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let app = &mut self.app;
        match event {
            WindowEvent::CloseRequested => {
                app.close();
                self.leave(event_loop);
            }
            WindowEvent::RedrawRequested => {
                app.render();
            }
            WindowEvent::SurfaceResized(size) => {
                if let Some(view) = app.view.as_mut() {
                    view.renderer.resize(size.width, size.height);
                }
                app.resize();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(view) = app.view.as_mut() {
                    view.renderer.set_scale(scale_factor as f32);
                }
                app.resize();
            }
            WindowEvent::ModifiersChanged(modifiers) => app.set_modifiers(modifiers.state()),
            WindowEvent::Focused(focused) => app.focus(focused),
            WindowEvent::KeyboardInput { event, .. } => app.keyboard(&event),
            WindowEvent::PointerMoved { position, .. } => app.pointer_moved(position.x, position.y),
            WindowEvent::PointerButton { state, button, .. } => {
                let button = match button.mouse_button() {
                    Some(MouseButton::Left) => 0,
                    Some(MouseButton::Middle) => 1,
                    Some(MouseButton::Right) => 2,
                    _ => return,
                };
                app.pointer_button(button, state == ElementState::Pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => app.scroll(match delta {
                MouseScrollDelta::LineDelta(_, y) => f64::from(y) * WHEEL_LINES,
                MouseScrollDelta::PixelDelta(p) => p.y / 16.0,
                _ => 0.0,
            }),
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

pub fn run(start: Start, settings: Settings, config_error: Option<String>) -> Result<(), AppError> {
    let event_loop = EventLoop::new()?;
    let proxy = event_loop.create_proxy();
    let waker = Arc::new(move || proxy.wake_up());
    let error = Rc::new(RefCell::new(None));
    let desktop = Desktop {
        app: App::new(start, settings, config_error, waker, None),
        error: error.clone(),
    };
    event_loop.run_app(Box::new(desktop))?;
    let error = error.take();
    error.map_or(Ok(()), Err)
}
