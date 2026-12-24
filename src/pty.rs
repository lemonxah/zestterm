use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;
use winit::event_loop::EventLoopProxy;
use zestterm_vt::Terminal;

#[derive(Error, Debug)]
pub enum PtyError {
    #[error("could not start the shell: {0}")]
    Start(String),
    #[error("could not start a terminal thread: {0}")]
    Thread(#[from] std::io::Error),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
    pub width: u32,
    pub height: u32,
}

impl GridSize {
    fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows as u16,
            cols: self.cols as u16,
            pixel_width: self.width as u16,
            pixel_height: self.height as u16,
        }
    }
}

struct Shared {
    terminal: Mutex<Terminal>,
    dirty: AtomicBool,
    closed: AtomicBool,
}

pub struct Session {
    shared: Arc<Shared>,
    master: Box<dyn MasterPty + Send>,
    input: Sender<Vec<u8>>,
    size: GridSize,
}

fn command(args: &[String]) -> CommandBuilder {
    let mut command = match args {
        [] => CommandBuilder::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())),
        [program, rest @ ..] => {
            let mut command = CommandBuilder::new(program);
            command.args(rest);
            command
        }
    };
    if let Ok(directory) = std::env::current_dir() {
        command.cwd(directory);
    }
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "zestterm");
    command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    command
}

impl Session {
    pub fn start(
        args: &[String],
        terminal: Terminal,
        size: GridSize,
        proxy: EventLoopProxy,
    ) -> Result<Self, PtyError> {
        let start = |err: &dyn std::fmt::Display| PtyError::Start(err.to_string());
        let pair = native_pty_system()
            .openpty(size.pty())
            .map_err(|e| start(&e))?;
        let mut child = pair
            .slave
            .spawn_command(command(args))
            .map_err(|e| start(&e))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| start(&e))?;
        let mut writer = pair.master.take_writer().map_err(|e| start(&e))?;
        let (input, input_rx) = mpsc::channel::<Vec<u8>>();
        let shared = Arc::new(Shared {
            terminal: Mutex::new(terminal),
            dirty: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });

        thread::Builder::new()
            .name("pty-writer".into())
            .spawn(move || {
                while let Ok(bytes) = input_rx.recv() {
                    if writer
                        .write_all(&bytes)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        let state = shared.clone();
        let replies = input.clone();
        thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buffer = vec![0; 64 * 1024];
                while let Ok(count) = reader.read(&mut buffer) {
                    if count == 0 {
                        break;
                    }
                    let reply = {
                        let mut terminal = lock(&state.terminal);
                        terminal.feed(&buffer[..count]);
                        terminal.take_replies()
                    };
                    if !reply.is_empty() {
                        let _ = replies.send(reply);
                    }
                    if !state.dirty.swap(true, Ordering::AcqRel) {
                        proxy.wake_up();
                    }
                }
                let _ = child.wait();
                state.closed.store(true, Ordering::Release);
                proxy.wake_up();
            })?;

        Ok(Self {
            shared,
            master: pair.master,
            input,
            size,
        })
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

    pub fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(bytes);
    }

    pub fn resize(&mut self, size: GridSize) {
        if size == self.size {
            return;
        }
        self.size = size;
        let mut terminal = self.terminal();
        terminal.resize(size.cols, size.rows);
        terminal.set_pixel_size(size.width, size.height);
        drop(terminal);
        let _ = self.master.resize(size.pty());
    }
}

fn lock(terminal: &Mutex<Terminal>) -> MutexGuard<'_, Terminal> {
    terminal.lock().unwrap_or_else(PoisonError::into_inner)
}
