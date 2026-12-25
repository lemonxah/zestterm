use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use thiserror::Error;

use crate::host::Waker;
use crate::link::{Link, Restored, same_build};
use crate::server::{self, Claim};
use crate::wire::{self, Event, Info, Request, State};

pub const SERVE: &str = "--serve";
const PATIENCE: Duration = Duration::from_secs(3);
const LONGEST_NAME: usize = 40;

#[derive(Error, Debug)]
pub enum SessionError {
    #[error("there is no session called {0}. List them with: zestterm --sessions")]
    Unknown(String),
    #[error("there is no detached session. List all with: zestterm --sessions")]
    NoneDetached,
    #[error("a session name has 1 to {LONGEST_NAME} letters, digits, - or _")]
    BadName,
    #[error("could not reach the session: {0}")]
    System(#[from] io::Error),
    #[cfg_attr(not(feature = "tty"), allow(dead_code))]
    #[error("zestterm-tty has no sessions. Open them in a window with: zestterm --attach")]
    OnConsole,
    #[error("the session ended unexpectedly")]
    Lost,
}

pub struct Found {
    pub name: String,
    pub pid: i32,
    pub info: Option<Info>,
}

struct Reached {
    stream: UnixStream,
    pid: i32,
    same: bool,
}

fn directory() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(base).join("zestterm"))
}

fn path(name: &str) -> Option<PathBuf> {
    Some(directory()?.join(format!("{name}.sock")))
}

pub fn check_name(name: &str) -> Result<(), SessionError> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if (1..=LONGEST_NAME).contains(&name.len())
        && !name.starts_with('-')
        && name.chars().all(allowed)
    {
        Ok(())
    } else {
        Err(SessionError::BadName)
    }
}

fn peer(stream: &UnixStream) -> io::Result<i32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &raw mut length,
        )
    };
    if result == 0 {
        Ok(peer.pid)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn reach(name: &str) -> Option<Reached> {
    let mut stream = UnixStream::connect(path(name)?).ok()?;
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    let same = same_build(&mut stream).ok()?;
    stream.set_read_timeout(None).ok()?;
    let pid = peer(&stream).ok()?;
    Some(Reached { stream, pid, same })
}

fn look(name: &str) -> Option<Found> {
    let Reached {
        mut stream,
        pid,
        same,
    } = reach(name)?;
    let info = if same {
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        wire::send(&mut stream, &Request::Info).ok()?;
        match wire::receive(&mut stream) {
            Ok(Event::Info(info)) => Some(info),
            _ => None,
        }
    } else {
        None
    };
    Some(Found {
        name: name.to_owned(),
        pid,
        info,
    })
}

pub fn list() -> Vec<Found> {
    let entries = directory().and_then(|directory| fs::read_dir(directory).ok());
    let mut names: Vec<String> = entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some(name.strip_suffix(".sock")?.to_owned())
        })
        .collect();
    names.sort_by_key(|name| (name.parse::<u32>().unwrap_or(u32::MAX), name.clone()));
    names.iter().filter_map(|name| look(name)).collect()
}

pub fn waiting() -> Vec<String> {
    let mut waiting: Vec<(u64, String)> = list()
        .into_iter()
        .filter_map(|found| {
            let info = found.info?;
            (info.state != State::Attached).then_some((info.seconds, found.name))
        })
        .collect();
    waiting.sort();
    waiting.into_iter().map(|(_, name)| name).collect()
}

pub fn exists(name: &str) -> bool {
    reach(name).is_some()
}

pub fn pick(name: Option<&str>) -> Result<Found, SessionError> {
    if let Some(name) = name {
        check_name(name)?;
        return look(name).ok_or_else(|| SessionError::Unknown(name.to_owned()));
    }
    if let Some(found) = waiting().first().and_then(|name| look(name)) {
        return Ok(found);
    }
    list()
        .into_iter()
        .find(|found| found.info.is_none())
        .ok_or(SessionError::NoneDetached)
}

pub fn run_its_own_build(found: &Found) -> SessionError {
    let program = format!("/proc/{}/exe", found.pid);
    let error = Command::new(program)
        .arg0("zestterm")
        .args(["--attach", &found.name])
        .exec();
    SessionError::System(error)
}

pub fn attach(name: &str, waker: Waker) -> Result<(Link, Restored), SessionError> {
    let reached = reach(name).ok_or_else(|| SessionError::Unknown(name.to_owned()))?;
    Ok(Link::connect(reached.stream, waker)?)
}

pub fn start(name: Option<&str>, keep_lost: u64, waker: Waker) -> io::Result<(Link, Restored)> {
    let (mut ours, theirs) = UnixStream::pair()?;
    let mut server = Command::new("/proc/self/exe")
        .arg0("zestterm")
        .args([SERVE, &keep_lost.to_string()])
        .args(name)
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || server.wait());
    ours.set_read_timeout(Some(PATIENCE))?;
    if !same_build(&mut ours)? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    ours.set_read_timeout(None)?;
    Link::connect(ours, waker)
}

fn claim(wanted: Option<&str>) -> Option<Claim> {
    let directory = directory()?;
    let _ = DirBuilder::new().mode(0o700).create(&directory);
    let guard = File::create(directory.join("lock")).ok()?;
    guard.lock().ok()?;
    let numbers = (1..1000).map(|number: u32| number.to_string());
    for name in wanted.map(str::to_owned).into_iter().chain(numbers) {
        let path = path(&name)?;
        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                continue;
            }
            fs::remove_file(&path).ok()?;
        }
        let listener = UnixListener::bind(&path).ok()?;
        return Some(Claim {
            name,
            path,
            listener,
        });
    }
    None
}

fn first_client() -> io::Result<UnixStream> {
    let first = io::stdin().as_fd().try_clone_to_owned()?;
    let nothing = File::open("/dev/null")?;
    unsafe { libc::dup2(nothing.as_raw_fd(), 0) };
    Ok(UnixStream::from(first))
}

fn in_appimage() -> bool {
    let root = std::env::var_os("APPDIR").filter(|root| !root.is_empty());
    root.zip(std::env::current_exe().ok())
        .is_some_and(|(root, program)| program.starts_with(root))
}

pub fn serve(arguments: &[String]) -> ExitCode {
    if !in_appimage() {
        unsafe { libc::close_range(3, libc::c_uint::MAX, 0) };
    }
    unsafe {
        libc::setsid();
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
    let _ = fs::write("/proc/self/comm", "zestterm-server");
    let minutes = arguments.first().and_then(|text| text.parse().ok());
    let keep_lost = Duration::from_secs(60 * minutes.unwrap_or(60u64).min(1 << 32));
    let name = arguments.get(1).filter(|name| check_name(name).is_ok());
    let Ok(first) = first_client() else {
        return ExitCode::FAILURE;
    };
    server::serve(first, claim(name.map(String::as_str)), keep_lost);
    ExitCode::SUCCESS
}

fn age(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

pub fn print() {
    let found = list();
    if found.is_empty() {
        println!("no sessions");
        return;
    }
    println!("{:<12} {:<9} {:<5} RUNNING", "NAME", "STATE", "FOR");
    for Found { name, info, .. } in found {
        match info {
            Some(info) => {
                let state = match info.state {
                    State::Attached => "attached",
                    State::Detached => "detached",
                    State::Lost => "lost",
                };
                let programs = info.programs.join(", ");
                println!("{name:<12} {state:<9} {:<5} {programs}", age(info.seconds));
            }
            None => println!("{name:<12} started by another build of zestterm"),
        }
    }
}

pub fn end(name: &str) -> Result<(), SessionError> {
    check_name(name)?;
    let mut reached = reach(name).ok_or_else(|| SessionError::Unknown(name.to_owned()))?;
    if reached.same {
        wire::send(&mut reached.stream, &Request::End)?;
    } else if unsafe { libc::kill(reached.pid, libc::SIGTERM) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_to_use_as_files() {
        for good in ["1", "work", "a-b_c", &"x".repeat(LONGEST_NAME)] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in ["", "../x", "a b", "-x", ".", "é", &"x".repeat(41)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ages_use_the_largest_unit() {
        let shown = [5, 65, 7300, 200_000].map(age);
        assert_eq!(shown, ["5s", "1m", "2h", "2d"]);
    }
}
