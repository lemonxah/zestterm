use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use zestterm_vt::{Colors, Terminal};

use crate::host::Waker;
use crate::process;
use crate::pty::{GridSize, Launch, Pty, PtyError};
use crate::wire::Request;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Shared {
    terminal: Mutex<Terminal>,
    dirty: AtomicBool,
    closed: AtomicBool,
    waker: Waker,
}

impl Shared {
    pub fn new(terminal: Terminal, waker: Waker) -> Arc<Self> {
        Arc::new(Self {
            terminal: Mutex::new(terminal),
            dirty: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            waker,
        })
    }

    pub fn feed(&self, bytes: &[u8]) -> Vec<u8> {
        let reply = {
            let mut terminal = lock(&self.terminal);
            terminal.feed(bytes);
            terminal.take_replies()
        };
        if !self.dirty.swap(true, Ordering::AcqRel) {
            (self.waker)();
        }
        reply
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        (self.waker)();
    }
}

enum Backend {
    Local(Pty),
    Remote { id: u32, requests: Sender<Request> },
}

pub struct Session {
    shared: Arc<Shared>,
    backend: Backend,
    pid: i32,
    size: GridSize,
}

impl Session {
    pub fn local(
        launch: &Launch,
        terminal: Terminal,
        size: GridSize,
        waker: Waker,
    ) -> Result<Self, PtyError> {
        let shared = Shared::new(terminal, waker);
        let (fed, ended) = (shared.clone(), shared.clone());
        let pty = Pty::spawn(
            launch,
            size,
            move |bytes| fed.feed(bytes),
            move || ended.close(),
        )?;
        Ok(Self {
            shared,
            pid: pty.pid,
            backend: Backend::Local(pty),
            size,
        })
    }

    pub fn remote(
        id: u32,
        pid: i32,
        shared: Arc<Shared>,
        size: GridSize,
        requests: Sender<Request>,
    ) -> Self {
        Self {
            shared,
            backend: Backend::Remote { id, requests },
            pid,
            size,
        }
    }

    pub fn terminal(&self) -> MutexGuard<'_, Terminal> {
        lock(&self.shared.terminal)
    }

    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    pub fn shell(&self) -> i32 {
        self.pid
    }

    pub fn foreground(&self) -> Option<i32> {
        process::foreground(self.pid)
    }

    pub fn write(&self, bytes: Vec<u8>) {
        match &self.backend {
            Backend::Local(pty) => pty.write(bytes),
            Backend::Remote { id, requests } => {
                let _ = requests.send(Request::Input { id: *id, bytes });
            }
        }
    }

    fn after(&self, change: impl FnOnce(&mut Terminal), tell: impl FnOnce(u32) -> Request) {
        let reply = {
            let mut terminal = self.terminal();
            change(&mut terminal);
            terminal.take_replies()
        };
        match &self.backend {
            Backend::Local(pty) if !reply.is_empty() => pty.write(reply),
            Backend::Local(_) => {}
            Backend::Remote { id, requests } => {
                let _ = requests.send(tell(*id));
            }
        }
    }

    pub fn set_colors(&self, colors: Colors) {
        self.after(
            |terminal| terminal.set_colors(colors),
            |id| Request::Colors { id, colors },
        );
    }

    pub fn set_scrollback(&self, limit: usize) {
        self.after(
            |terminal| terminal.set_scrollback(limit),
            |id| Request::Scrollback { id, limit },
        );
    }

    pub fn resize(&mut self, size: GridSize) -> bool {
        if size == self.size {
            return false;
        }
        self.size = size;
        self.after(
            |terminal| {
                terminal.resize(size.cols, size.rows);
                terminal.set_pixel_size(size.width, size.height);
            },
            |id| Request::Resize { id, size },
        );
        if let Backend::Local(pty) = &self.backend {
            pty.resize(size);
        }
        true
    }

    pub fn close(self) {
        if let Backend::Remote { id, requests } = self.backend {
            let _ = requests.send(Request::Close { id });
        }
    }
}
