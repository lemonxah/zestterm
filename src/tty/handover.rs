use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{IoSlice, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use super::TtyError;

pub const RUN: &str = "run";
const SOCKET: &str = "ZESTTERM_SOCKET";
const SEAT_SOCKET: &str = "SEATD_SOCK";
const SYSTEM_SEAT: &str = "/run/seatd.sock";
const CAUGHT: [&str; 6] = [
    "startx",
    "xinit",
    "startplasma-wayland",
    "kwin_wayland",
    "gnome-session",
    "gnome-shell",
];
const PRIVATE: [&str; 5] = [
    SOCKET,
    SEAT_SOCKET,
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "COLORTERM",
];
const LIMIT: usize = 4 << 20;
const PATIENCE: Duration = Duration::from_secs(2);
const KILL_AFTER: Duration = Duration::from_secs(5);
const REFUSED: u8 = 0;
const FAILED: u8 = 1;
const ENDED: u8 = 2;

fn paths(process: u32) -> Option<[PathBuf; 3]> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())?;
    let base = PathBuf::from(base);
    Some(["sock", "seat", "bin"].map(|end| base.join(format!("zestterm-tty-{process}.{end}"))))
}

pub fn clean(process: u32) {
    if let Some([requests, seats, commands]) = paths(process) {
        let _ = std::fs::remove_file(requests);
        let _ = std::fs::remove_file(seats);
        for name in CAUGHT {
            let _ = std::fs::remove_file(commands.join(name));
        }
        let _ = std::fs::remove_dir(commands);
    }
}

fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|directory| directory.join(name))
        .find(|file| file.is_file())
}

pub struct Listener {
    requests: UnixListener,
    seats: UnixListener,
    environment: Vec<(String, OsString)>,
}

impl Listener {
    pub fn open() -> Option<Self> {
        let process = std::process::id();
        clean(process);
        let [requests, seats, commands] = paths(process)?;
        let mut environment = vec![(SOCKET.to_owned(), requests.clone().into_os_string())];
        if !Path::new(SYSTEM_SEAT).exists() {
            environment.push((SEAT_SOCKET.to_owned(), seats.clone().into_os_string()));
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(program) = std::env::current_exe()
            && std::fs::create_dir(&commands).is_ok()
        {
            for name in CAUGHT {
                if find(name, &path).is_some() {
                    let _ = std::os::unix::fs::symlink(&program, commands.join(name));
                }
            }
            let all = std::iter::once(commands).chain(std::env::split_paths(&path));
            if let Ok(path) = std::env::join_paths(all) {
                environment.push(("PATH".to_owned(), path));
            }
        }
        let bind = |path| {
            let listener = UnixListener::bind(path).ok()?;
            listener.set_nonblocking(true).ok()?;
            Some(listener)
        };
        Some(Self {
            requests: bind(requests)?,
            seats: bind(seats)?,
            environment,
        })
    }

    pub fn environment(&self) -> Vec<(String, OsString)> {
        self.environment.clone()
    }

    pub fn sockets(&self) -> [&UnixListener; 2] {
        [&self.requests, &self.seats]
    }

    pub fn accept(&self) -> Option<Request> {
        if let Ok((stream, _)) = self.requests.accept() {
            return Request::read(stream);
        }
        let (stream, _) = self.seats.accept().ok()?;
        let process = rustix::net::sockopt::socket_peercred(&stream).ok()?.pid;
        let name = std::fs::read_to_string(format!("/proc/{}/comm", process.as_raw_nonzero()));
        Some(Request {
            name: name.map_or_else(|_| "A program".into(), |name| name.trim().to_owned()),
            ask: true,
            stream,
            kind: Kind::Seat(process),
        })
    }

    pub fn turn_away(&self) {
        for socket in self.sockets() {
            while socket.accept().is_ok() {}
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        clean(std::process::id());
    }
}

struct Program {
    command: Vec<OsString>,
    environment: Vec<OsString>,
    files: [OwnedFd; 3],
}

enum Kind {
    Seat(Pid),
    Program(Program),
}

pub struct Request {
    pub name: String,
    pub ask: bool,
    stream: UnixStream,
    kind: Kind,
}

fn write_list(out: &mut Vec<u8>, list: &[OsString]) {
    out.extend((list.len() as u32).to_le_bytes());
    for item in list {
        out.extend((item.len() as u32).to_le_bytes());
        out.extend(item.as_bytes());
    }
}

fn read_number(from: &mut impl Read) -> Option<usize> {
    let mut number = [0; 4];
    from.read_exact(&mut number).ok()?;
    let number = u32::from_le_bytes(number) as usize;
    (number <= LIMIT).then_some(number)
}

fn read_list(from: &mut impl Read) -> Option<Vec<OsString>> {
    let count = read_number(from)?;
    let mut list = Vec::new();
    for _ in 0..count {
        let mut item = vec![0; read_number(from)?];
        from.read_exact(&mut item).ok()?;
        list.push(OsString::from_vec(item));
    }
    Some(list)
}

fn send_files(stream: &UnixStream, ask: bool, directory: &File) -> bool {
    let (output, errors) = (std::io::stdout(), std::io::stderr());
    let files = [output.as_fd(), errors.as_fd(), directory.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&files))
        && sendmsg(
            stream,
            &[IoSlice::new(&[ask.into()])],
            &mut control,
            SendFlags::NOSIGNAL,
        )
        .is_ok()
}

fn receive_files(stream: &UnixStream) -> Option<(bool, [OwnedFd; 3])> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut ask = [0];
    recvmsg(
        stream,
        &mut [IoSliceMut::new(&mut ask)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )
    .ok()?;
    let mut files = Vec::new();
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(received) = message {
            files.extend(received);
        }
    }
    Some((ask[0] != 0, files.try_into().ok()?))
}

impl Request {
    fn read(mut stream: UnixStream) -> Option<Self> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        let (ask, files) = receive_files(&stream)?;
        let command = read_list(&mut stream)?;
        let environment = read_list(&mut stream)?;
        let name = Path::new(command.first()?).file_name()?;
        Some(Self {
            name: name.to_string_lossy().into_owned(),
            ask,
            stream,
            kind: Kind::Program(Program {
                command,
                environment,
                files,
            }),
        })
    }

    pub fn refuse(mut self) {
        if matches!(self.kind, Kind::Program(_)) {
            let _ = self.stream.write_all(&[REFUSED, 0, 0, 0, 0]);
        }
    }
}

fn spawn(program: Program) -> std::io::Result<Child> {
    let [output, errors, directory] = program.files;
    let mut words = program.command.iter();
    let mut command = Command::new(words.next().ok_or(std::io::ErrorKind::InvalidInput)?);
    command.args(words).env_clear();
    for entry in &program.environment {
        let entry = entry.as_bytes();
        if let Some(at) = entry.iter().position(|byte| *byte == b'=') {
            command.env(
                OsStr::from_bytes(&entry[..at]),
                OsStr::from_bytes(&entry[at + 1..]),
            );
        }
    }
    let parent = unsafe { libc::getpid() };
    unsafe {
        command.stdout(output).stderr(errors).pre_exec(move || {
            libc::setpgid(0, 0);
            take_foreground();
            for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP, libc::SIGHUP] {
                libc::signal(signal, libc::SIG_DFL);
            }
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if libc::getppid() != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            if libc::fchdir(directory.as_raw_fd()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()
}

pub fn take_foreground() {
    unsafe {
        let before = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        libc::tcsetpgrp(0, libc::getpgrp());
        libc::signal(libc::SIGTTOU, before);
    }
}

pub struct Loan {
    process: Option<OwnedFd>,
    target: libc::pid_t,
    child: Option<Child>,
    stream: Option<UnixStream>,
    stopping: Option<Instant>,
    line: Option<libc::termios>,
}

impl Loan {
    pub fn new(request: Request) -> Self {
        println!(
            "\x1b[H\x1b[2J{} has the screens. Ctrl+C stops it.",
            request.name
        );
        let mut loan = Self {
            process: None,
            target: 0,
            child: None,
            stream: None,
            stopping: None,
            line: None,
        };
        match request.kind {
            Kind::Seat(process) => {
                loan.line = quiet_line(false);
                loan.target = process.as_raw_nonzero().get();
                loan.process = pidfd_open(process, PidfdFlags::empty()).ok();
            }
            Kind::Program(program) => {
                loan.line = quiet_line(true);
                let mut stream = request.stream;
                match spawn(program) {
                    Ok(child) => {
                        loan.target = -(child.id() as libc::pid_t);
                        loan.process = Pid::from_raw(child.id() as i32)
                            .and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok());
                        loan.child = Some(child);
                        loan.stream = Some(stream);
                    }
                    Err(error) => {
                        let _ = stream.write_all(&reply(FAILED, error.raw_os_error().unwrap_or(0)));
                    }
                }
            }
        }
        loan
    }

    pub fn process(&self) -> Option<&OwnedFd> {
        self.process.as_ref()
    }

    pub fn client(&self) -> Option<&UnixStream> {
        self.stream.as_ref()
    }

    pub fn reads_keys(&self) -> bool {
        self.child.is_none()
    }

    pub fn typed(&mut self) {
        let mut keys = [0; 64];
        let count = unsafe { libc::read(0, keys.as_mut_ptr().cast(), keys.len()) };
        if usize::try_from(count).is_ok_and(|count| keys[..count].contains(&3)) {
            self.stop();
        }
    }

    pub fn client_left(&mut self) {
        self.stream = None;
        self.stop();
    }

    fn stop(&mut self) {
        if self.process.is_some() && self.stopping.is_none() {
            self.stopping = Some(Instant::now());
            unsafe { libc::kill(self.target, libc::SIGTERM) };
        }
    }

    pub fn hurry(&mut self) {
        if self.process.is_some() && self.stopping.is_some_and(|at| at.elapsed() > KILL_AFTER) {
            unsafe { libc::kill(self.target, libc::SIGKILL) };
        }
    }

    pub fn ended(&mut self) {
        self.process = None;
        let status = self.child.take().and_then(|mut child| child.wait().ok());
        if let (Some(status), Some(stream)) = (status, &mut self.stream) {
            let code = status
                .code()
                .or_else(|| status.signal().map(|signal| 128 + signal));
            let _ = stream.write_all(&reply(ENDED, code.unwrap_or(1)));
        }
        self.stream = None;
        self.restore_line();
    }

    fn restore_line(&mut self) {
        take_foreground();
        if let Some(line) = self.line.take() {
            unsafe {
                libc::tcflush(0, libc::TCIFLUSH);
                libc::tcsetattr(0, libc::TCSANOW, &line);
            }
        }
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        self.stop();
        self.restore_line();
    }
}

fn reply(kind: u8, code: i32) -> [u8; 5] {
    let [a, b, c, d] = code.to_le_bytes();
    [kind, a, b, c, d]
}

fn quiet_line(signals: bool) -> Option<libc::termios> {
    let mut line = MaybeUninit::uninit();
    unsafe {
        if libc::tcgetattr(0, line.as_mut_ptr()) != 0 {
            return None;
        }
        let line: libc::termios = line.assume_init();
        let mut quiet = line;
        quiet.c_lflag &= !libc::ECHO;
        quiet.c_cc[libc::VSUSP] = 0;
        if !signals {
            quiet.c_lflag &= !(libc::ICANON | libc::ISIG);
            quiet.c_cc[libc::VMIN] = 0;
            quiet.c_cc[libc::VTIME] = 0;
        }
        libc::tcsetattr(0, libc::TCSANOW, &quiet);
        Some(line)
    }
}

pub fn on_screen() -> bool {
    let active = std::fs::read_to_string("/sys/class/tty/tty0/active").unwrap_or_default();
    std::fs::read_link("/proc/self/fd/0")
        .is_ok_and(|console| console.to_str() == Some(&format!("/dev/{}", active.trim())))
}

fn plain_environment() -> Vec<(OsString, OsString)> {
    let commands = std::env::var_os(SOCKET).map(|path| Path::new(&path).with_extension("bin"));
    std::env::vars_os()
        .filter(|(name, _)| PRIVATE.iter().all(|private| name != private))
        .map(|(name, value)| {
            if name == "TERM" {
                return (name, "linux".into());
            }
            if name == "PATH" {
                let kept = std::env::split_paths(&value)
                    .filter(|directory| Some(directory) != commands.as_ref());
                return (name, std::env::join_paths(kept).unwrap_or_default());
            }
            (name, value)
        })
        .collect()
}

pub fn caught(program: &OsStr) -> Option<String> {
    std::env::var_os(SOCKET)?;
    let name = Path::new(program).file_name()?.to_str()?;
    CAUGHT.contains(&name).then(|| name.to_owned())
}

pub fn run(command: Vec<OsString>, ask: bool) -> Result<ExitCode, TtyError> {
    let failed = |error| TtyError::System("could not run the program", error);
    let (program, arguments) = command.split_first().ok_or(TtyError::NoProgram)?;
    let environment = plain_environment();
    let Some(socket) = std::env::var_os(SOCKET) else {
        if super::on_console() {
            return Err(failed(Command::new(program).args(arguments).exec()));
        }
        return Err(TtyError::NotInside);
    };
    let path = environment.iter().find(|(name, _)| name == "PATH");
    if let (Some(name), Some((_, path))) = (program.to_str(), path)
        && !name.contains('/')
        && find(name, path).is_none()
    {
        return Err(failed(std::io::Error::from_raw_os_error(libc::ENOENT)));
    }
    let mut stream = UnixStream::connect(socket).map_err(|_| TtyError::NotInside)?;
    let directory = File::open(".").map_err(failed)?;
    if !send_files(&stream, ask, &directory) {
        return Err(TtyError::NotInside);
    }
    let environment: Vec<OsString> = environment
        .into_iter()
        .map(|(mut name, value)| {
            name.push("=");
            name.push(value);
            name
        })
        .collect();
    let mut message = Vec::new();
    write_list(&mut message, &command);
    write_list(&mut message, &environment);
    stream.write_all(&message).map_err(failed)?;
    let mut answer = [0; 5];
    stream
        .read_exact(&mut answer)
        .map_err(|_| TtyError::NotInside)?;
    let [kind, a, b, c, d] = answer;
    let code = i32::from_le_bytes([a, b, c, d]);
    match kind {
        REFUSED => Err(TtyError::Refused),
        FAILED => Err(failed(std::io::Error::from_raw_os_error(code))),
        _ => Ok(ExitCode::from(code as u8)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_survive_the_trip() {
        let list: Vec<OsString> = ["startx", "", "A=b c\n"].map(OsString::from).into();
        let mut bytes = Vec::new();
        write_list(&mut bytes, &list);
        assert_eq!(read_list(&mut bytes.as_slice()), Some(list));
        bytes.pop();
        assert_eq!(read_list(&mut bytes.as_slice()), None);
        assert_eq!(read_list(&mut [255u8; 8].as_slice()), None);
    }
}
