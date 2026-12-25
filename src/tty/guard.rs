use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};

use super::TtyError;

pub const INNER: &str = "--tty-inner";
const FALLBACK: &str = "ZESTTERM_FALLBACK";
const KEPT_LINES: usize = 20;
const KDSETMODE: libc::Ioctl = 0x4B3A;
const KD_TEXT: libc::c_int = 0;
const KDGKBMODE: libc::Ioctl = 0x4B44;
const KDSKBMODE: libc::Ioctl = 0x4B45;
const K_UNICODE: libc::c_int = 3;
const K_OFF: libc::c_int = 4;
const VT_SETMODE: libc::Ioctl = 0x5602;
const SIGNALS: [libc::c_int; 4] = [libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP, libc::SIGHUP];

#[repr(C)]
#[derive(Default)]
struct VtMode {
    mode: libc::c_char,
    waitv: libc::c_char,
    relsig: libc::c_short,
    acqsig: libc::c_short,
    frsig: libc::c_short,
}

struct KernelConsole {
    line: Option<libc::termios>,
    keyboard: libc::c_int,
}

impl KernelConsole {
    fn save() -> Self {
        let mut line = std::mem::MaybeUninit::uninit();
        let mut keyboard = K_UNICODE;
        let line = unsafe {
            libc::ioctl(0, KDGKBMODE, &mut keyboard);
            (libc::tcgetattr(0, line.as_mut_ptr()) == 0).then(|| line.assume_init())
        };
        if keyboard == K_OFF {
            keyboard = K_UNICODE;
        }
        Self { line, keyboard }
    }

    fn restore(&self) {
        unsafe {
            libc::ioctl(0, KDSKBMODE, self.keyboard);
            libc::ioctl(0, KDSETMODE, KD_TEXT);
            libc::ioctl(0, VT_SETMODE, &VtMode::default());
            if let Some(line) = &self.line {
                libc::tcsetattr(0, libc::TCSANOW, line);
            }
        }
    }
}

fn set_signals(handler: libc::sighandler_t) {
    for signal in SIGNALS {
        unsafe { libc::signal(signal, handler) };
    }
}

fn reason(status: ExitStatus) -> String {
    match (status.signal(), status.code()) {
        (Some(signal), _) => format!("it was stopped by signal {signal}"),
        (None, Some(code)) => format!("it ended with code {code}"),
        _ => "it ended unexpectedly".into(),
    }
}

fn is_session_leader() -> bool {
    unsafe { libc::getsid(0) == libc::getpid() }
}

fn plain_shell() -> TtyError {
    let mut shells = vec!["/bin/sh".to_owned()];
    if std::env::var_os(FALLBACK).is_none()
        && let Ok(shell) = std::env::var("SHELL")
        && !shell.contains("zestterm")
    {
        shells.insert(0, shell);
    }
    let mut failure = TtyError::NotConsole;
    for shell in shells {
        let error = Command::new(shell).env(FALLBACK, "1").exec();
        failure = TtyError::System("could not start a shell", error);
    }
    failure
}

fn supervise(command: &[String]) -> Result<(), String> {
    let parent = unsafe { libc::getpid() };
    let mut inner = Command::new("/proc/self/exe");
    inner
        .arg0("zestterm")
        .arg(INNER)
        .args(command)
        .stderr(Stdio::piped());
    unsafe {
        inner.pre_exec(move || {
            set_signals(libc::SIG_DFL);
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if libc::getppid() != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let mut child = inner.spawn().map_err(|error| error.to_string())?;
    let errors = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut kept = VecDeque::new();
        for line in errors
            .into_iter()
            .flat_map(|errors| BufReader::new(errors).split(b'\n'))
            .map_while(Result::ok)
        {
            if kept.len() == KEPT_LINES {
                kept.pop_front();
            }
            kept.push_back(String::from_utf8_lossy(&line).into_owned());
        }
        kept
    });
    let status = child.wait().map_err(|error| error.to_string())?;
    super::handover::clean(child.id());
    super::handover::take_foreground();
    if status.success() {
        return Ok(());
    }
    let started = std::time::Instant::now();
    while !reader.is_finished() && started.elapsed().as_millis() < 500 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut lines = Vec::new();
    if reader.is_finished() {
        lines.extend(reader.join().unwrap_or_default());
    }
    lines.push(format!("the graphical console stopped: {}", reason(status)));
    Err(lines.join("\n"))
}

pub fn run(command: &[String]) -> Result<(), TtyError> {
    if !super::on_console() {
        return Err(TtyError::NotConsole);
    }
    let console = KernelConsole::save();
    set_signals(libc::SIG_IGN);
    let result = supervise(command);
    set_signals(libc::SIG_DFL);
    console.restore();
    let Err(message) = result else {
        return Ok(());
    };
    eprintln!("\n{message}\nzestterm: this is the normal Linux console again");
    if !crate::sessions::waiting().is_empty() {
        eprintln!(
            "zestterm: your shells are still running. Get them back with: zestterm-tty --attach"
        );
    }
    if is_session_leader() {
        return Err(plain_shell());
    }
    Err(TtyError::Stopped)
}
