use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use winit::cursor::CursorIcon;
use winit::window::{UserAttentionType, Window};

use crate::config::WindowConfig;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub type Copied = Rc<RefCell<[String; 2]>>;

pub enum Host {
    Window(Arc<dyn Window>),
    #[cfg_attr(not(feature = "tty"), allow(dead_code))]
    Console(Rc<Cell<bool>>),
}

impl Host {
    pub fn request_redraw(&self) {
        match self {
            Self::Window(window) => window.request_redraw(),
            Self::Console(wanted) => wanted.set(true),
        }
    }

    pub fn set_title(&self, title: &str) {
        if let Self::Window(window) = self {
            window.set_title(title);
        }
    }

    pub fn configure(&self, new: &WindowConfig, old: &WindowConfig) {
        if let Self::Window(window) = self {
            window.set_transparent(new.opacity < 1.0);
            window.set_blur(new.blur);
            if new.decorations != old.decorations {
                window.set_decorations(new.decorations);
            }
        }
    }

    pub fn request_attention(&self) {
        if let Self::Window(window) = self {
            window.request_user_attention(Some(UserAttentionType::Informational));
        }
    }

    pub fn set_pointer(&self, icon: CursorIcon) {
        if let Self::Window(window) = self {
            window.set_cursor(icon.into());
        }
    }
}
