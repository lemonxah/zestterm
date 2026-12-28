use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::shell;

pub static EXTRA: OnceLock<Vec<(String, OsString)>> = OnceLock::new();

const FOREIGN: [&str; 18] = [
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "KITTY_WINDOW_ID",
    "KITTY_PID",
    "KITTY_PUBLIC_KEY",
    "KITTY_INSTALLATION_DIR",
    "KITTY_LISTEN_ON",
    "ALACRITTY_WINDOW_ID",
    "ALACRITTY_SOCKET",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_BIN_DIR",
    "WEZTERM_PANE",
    "WEZTERM_EXECUTABLE",
    "KONSOLE_VERSION",
    "VTE_VERSION",
    "TERMINFO",
];

#[derive(Error, Debug)]
pub enum PtyError {
    #[error("could not start the shell: {0}")]
    Start(String),
    #[error("could not start a terminal thread: {0}")]
    Thread(#[from] io::Error),
    #[error("{0}")]
    Session(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Serialize, Deserialize)]
pub struct Launch {
    program: Vec<String>,
    directory: Option<OsString>,
    environment: Vec<(OsString, OsString)>,
}

fn outside(paths: &OsStr, bundle: &Path) -> OsString {
    let kept = std::env::split_paths(paths).filter(|path| !path.starts_with(bundle));
    std::env::join_paths(kept).unwrap_or_default()
}

impl Launch {
    pub fn new(program: &[String], directory: Option<PathBuf>) -> Self {
        let program = if program.is_empty() {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())]
        } else {
            program.to_vec()
        };
        let directory = directory
            .filter(|path| path.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .map(PathBuf::into_os_string);
        let mut environment: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(name, _)| FOREIGN.iter().all(|foreign| name != foreign))
            .collect();
        if let Some(bundle) = std::env::var_os("APPDIR").filter(|bundle| !bundle.is_empty()) {
            environment.retain_mut(|(name, value)| {
                if name == "LD_LIBRARY_PATH" {
                    *value = outside(value, Path::new(&bundle));
                }
                !value.is_empty() || name != "LD_LIBRARY_PATH"
            });
        }
        environment.push(("TERM".into(), "xterm-256color".into()));
        for (name, value) in EXTRA.get().into_iter().flatten() {
            environment.push((name.into(), value.clone()));
        }
        for (name, value) in [
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "zestterm"),
            ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
        ] {
            environment.push((name.into(), value.into()));
        }
        Self {
            program,
            directory,
            environment,
        }
    }

    pub fn integrate(&mut self) {
        let program = self.program.first().map(Path::new);
        if program.and_then(Path::file_name) != Some(OsStr::new("zsh")) {
            return;
        }
        let Some(folder) = shell::zsh_folder() else {
            return;
        };
        if let Some((name, _)) = self
            .environment
            .iter_mut()
            .find(|(name, _)| name == "ZDOTDIR")
        {
            *name = "ZESTTERM_ZDOTDIR".into();
        }
        self.environment.push(("ZDOTDIR".into(), folder.into()));
    }

    #[cfg(test)]
    pub fn set(&mut self, name: &str, value: impl Into<OsString>) {
        self.environment.retain(|(known, _)| known != name);
        self.environment.push((name.into(), value.into()));
    }

    fn command(&self) -> CommandBuilder {
        let mut command = CommandBuilder::from_argv(self.program.iter().map(Into::into).collect());
        if let Some(directory) = &self.directory {
            command.cwd(directory);
        }
        command.env_clear();
        for (name, value) in &self.environment {
            command.env(name, value);
        }
        command
    }
}

struct Channel {
    file: File,
    wake: UnixStream,
    stopped: Arc<AtomicBool>,
}

impl Channel {
    fn wait(&self, events: libc::c_short) -> bool {
        let watch = |fd, events| libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let mut fds = [
            watch(self.file.as_raw_fd(), events),
            watch(self.wake.as_raw_fd(), libc::POLLIN),
        ];
        loop {
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } >= 0 {
                return !self.stopped.load(Ordering::Acquire) && fds[1].revents == 0;
            }
            if io::Error::last_os_error().kind() != ErrorKind::Interrupted {
                return false;
            }
        }
    }

    fn read(&self, buffer: &mut [u8]) -> usize {
        while !self.stopped.load(Ordering::Acquire) {
            match (&self.file).read(buffer) {
                Ok(count) => return count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    if !self.wait(libc::POLLIN) {
                        return 0;
                    }
                }
                Err(_) => return 0,
            }
        }
        0
    }

    fn write(&self, mut bytes: &[u8]) -> bool {
        while !bytes.is_empty() {
            match (&self.file).write(bytes) {
                Ok(count) if count > 0 => bytes = &bytes[count..],
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() != ErrorKind::WouldBlock => return false,
                _ => {
                    if !self.wait(libc::POLLOUT) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

fn own_file(master: &dyn MasterPty) -> io::Result<File> {
    let raw = master.as_raw_fd().ok_or(ErrorKind::Unsupported)?;
    let file = File::from(unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned()?);
    unsafe {
        let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(file)
}

pub struct Pty {
    pub pid: i32,
    master: Box<dyn MasterPty + Send>,
    input: Sender<Vec<u8>>,
    stopped: Arc<AtomicBool>,
    _wake: UnixStream,
}

impl Pty {
    pub fn spawn(
        launch: &Launch,
        size: GridSize,
        mut output: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<Self, PtyError> {
        let start = |error: &dyn std::fmt::Display| PtyError::Start(error.to_string());
        let pair = native_pty_system()
            .openpty(size.pty())
            .map_err(|e| start(&e))?;
        let (own_wake, wake) = UnixStream::pair()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let channel = Arc::new(Channel {
            file: own_file(&*pair.master)?,
            wake,
            stopped: stopped.clone(),
        });
        let mut child = pair
            .slave
            .spawn_command(launch.command())
            .map_err(|e| start(&e))?;
        drop(pair.slave);
        let pid = child.process_id().map_or(0, |pid| pid as i32);
        let (input, queue) = mpsc::channel::<Vec<u8>>();

        let writer = channel.clone();
        thread::Builder::new()
            .name("pty-writer".into())
            .spawn(move || {
                while let Ok(bytes) = queue.recv() {
                    if !writer.write(&bytes) {
                        break;
                    }
                }
            })?;

        let replies = input.clone();
        thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buffer = vec![0; 64 * 1024];
                loop {
                    let count = channel.read(&mut buffer);
                    if count == 0 {
                        break;
                    }
                    let reply = output(&buffer[..count]);
                    if !reply.is_empty() {
                        let _ = replies.send(reply);
                    }
                }
                drop((channel, replies, output));
                let _ = child.wait();
                ended();
            })?;

        Ok(Self {
            pid,
            master: pair.master,
            input,
            stopped,
            _wake: own_wake,
        })
    }

    pub fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(bytes);
    }

    pub fn resize(&self, size: GridSize) {
        let _ = self.master.resize(size.pty());
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    const SIZE: GridSize = GridSize {
        cols: 80,
        rows: 24,
        width: 800,
        height: 480,
    };

    fn start(script: &str) -> (Pty, Arc<Mutex<Vec<u8>>>, Receiver<()>) {
        let program = ["/bin/sh", "-c", script].map(str::to_owned);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (tell, ended) = mpsc::channel();
        let output = seen.clone();
        let pty = Pty::spawn(
            &Launch::new(&program, None),
            SIZE,
            move |bytes| {
                output.lock().unwrap().extend_from_slice(bytes);
                Vec::new()
            },
            move || {
                let _ = tell.send(());
            },
        )
        .unwrap();
        (pty, seen, ended)
    }

    fn wait_for(seen: &Mutex<Vec<u8>>, text: &str) {
        for _ in 0..500 {
            if String::from_utf8_lossy(&seen.lock().unwrap()).contains(text) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let seen = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
        panic!("{text:?} is not in {seen:?}");
    }

    #[test]
    fn shells_do_not_get_the_library_paths_of_an_appimage() {
        let bundle = Path::new("/tmp/.mount_a");
        let kept = |paths: &str| outside(paths.as_ref(), bundle);
        assert_eq!(kept("/tmp/.mount_a/usr/lib/x"), "");
        assert_eq!(kept("/opt/lib:/tmp/.mount_a/usr/lib/x:/b"), "/opt/lib:/b");
    }

    #[test]
    fn a_program_is_fed_and_reports_its_end() {
        let (pty, seen, ended) = start("read a; echo got-$a-$COLORTERM");
        pty.write(b"one\n".to_vec());
        ended.recv_timeout(Duration::from_secs(5)).unwrap();
        wait_for(&seen, "got-one-truecolor");
    }

    #[test]
    fn dropping_hangs_up_without_typing_anything() {
        let file = std::env::temp_dir().join(format!("zestterm-pty-{}", std::process::id()));
        let path = file.display();
        let script = format!(
            "trap 'echo hup > {path}; exit' HUP; echo ready; read a; echo typed > {path}; while :; do sleep 0.1; done"
        );
        let (pty, seen, ended) = start(&script);
        wait_for(&seen, "ready");
        pty.write(b"half a line".to_vec());
        drop(pty);
        ended.recv_timeout(Duration::from_secs(5)).unwrap();
        let written = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(written.unwrap(), "hup\n");
    }

    #[test]
    fn a_program_that_never_stops_writing_can_be_closed() {
        let (pty, seen, ended) = start("yes");
        wait_for(&seen, "y");
        drop(pty);
        ended.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let launch = Launch::new(&["/no/such/program".to_owned()], None);
        let result = Pty::spawn(&launch, SIZE, |_| Vec::new(), || {});
        assert!(matches!(result, Err(PtyError::Start(_))));
    }
}
