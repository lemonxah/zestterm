mod app;
mod config;
mod font;
mod git;
mod host;
mod input;
mod keys;
mod layout;
mod link;
mod pane;
mod pictures;
mod process;
mod pty;
mod render;
mod server;
mod session;
mod sessions;
mod status;
mod theme;
#[cfg(all(target_os = "linux", feature = "tty"))]
mod tty;
mod window;
mod wire;

use std::process::ExitCode;

use thiserror::Error;
use winit::error::{CreateWindowError, EventLoopError};

use crate::app::Start;
use crate::config::Settings;
use crate::pty::PtyError;
use crate::render::RenderError;
use crate::sessions::SessionError;

#[derive(Error, Debug)]
pub enum AppError {
    #[error("could not start the event loop: {0}")]
    EventLoop(#[from] EventLoopError),
    #[error("could not open a window: {0}")]
    Window(#[from] CreateWindowError),
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Pty(#[from] PtyError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("no desktop is running here. On a text console, use: zestterm-tty")]
    NoDesktop,
    #[cfg(all(target_os = "linux", feature = "tty"))]
    #[error(transparent)]
    Tty(#[from] tty::TtyError),
    #[cfg(not(all(target_os = "linux", feature = "tty")))]
    #[error("this build has no --tty support")]
    NoTty,
}

fn has_desktop() -> bool {
    !cfg!(target_os = "linux")
        || ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn load_settings() -> (Settings, Option<String>) {
    let (settings, config_error) = Settings::load(&Settings::builtin());
    if let Some(error) = &config_error {
        eprintln!("zestterm: {error}");
    }
    (settings, config_error)
}

const ATTACH: &str = "--attach";
const NAMED: &str = "--session";
const ON_DESKTOP: &str = "--window";
const ON_CONSOLE: &str = "--tty";

fn attach_to(name: Option<&str>, mode: &str) -> Result<Start, AppError> {
    let found = sessions::pick(name)?;
    if found.info.is_none() {
        return Err(sessions::run_its_own_build(&found, mode).into());
    }
    Ok(Start::Attach(found.name))
}

fn what_to_start(mut arguments: Vec<String>, mode: &str) -> Result<Start, AppError> {
    let mut name = None;
    match arguments.first().map(String::as_str) {
        Some(ATTACH) => return attach_to(arguments.get(1).map(String::as_str), mode),
        Some(NAMED) => {
            let wanted = arguments.get(1).cloned().unwrap_or_default();
            sessions::check_name(&wanted)?;
            if sessions::exists(&wanted) {
                return attach_to(Some(&wanted), mode);
            }
            name = Some(wanted);
            arguments.drain(..2);
        }
        _ => {}
    }
    if arguments.first().is_some_and(|a| a == "-e") {
        arguments.remove(0);
    }
    Ok(Start::Run {
        command: arguments,
        name,
    })
}

fn on_console(mut arguments: Vec<String>) -> Result<ExitCode, AppError> {
    #[cfg(all(target_os = "linux", feature = "tty"))]
    {
        if arguments.first().is_some_and(|a| a == tty::handover::RUN) {
            let command = std::env::args_os().skip(2);
            let command = command.skip_while(|a| a == tty::handover::RUN);
            return Ok(tty::handover::run(command.collect(), false)?);
        }
        if arguments.first().is_none_or(|a| a != tty::guard::INNER) {
            if arguments.first().is_some_and(|a| a == ATTACH || a == NAMED) {
                what_to_start(arguments.clone(), ON_CONSOLE)?;
            }
            tty::guard::run(&arguments)?;
            return Ok(ExitCode::SUCCESS);
        }
        arguments.remove(0);
        let (settings, config_error) = load_settings();
        let arrange = arguments.first().is_some_and(|a| a == "--arrange");
        if arrange {
            arguments.remove(0);
        }
        let starts = if arguments == [ATTACH] {
            sessions::waiting().into_iter().map(Start::Attach).collect()
        } else {
            vec![what_to_start(arguments, ON_CONSOLE)?]
        };
        tty::run(starts, arrange, settings, config_error)?;
        Ok(ExitCode::SUCCESS)
    }
    #[cfg(not(all(target_os = "linux", feature = "tty")))]
    {
        arguments.clear();
        Err(AppError::NoTty)
    }
}

fn on_desktop(arguments: Vec<String>) -> Result<ExitCode, AppError> {
    if !has_desktop() {
        return Err(AppError::NoDesktop);
    }
    let start = what_to_start(arguments, ON_DESKTOP)?;
    let (settings, config_error) = load_settings();
    window::run(start, settings, config_error)?;
    Ok(ExitCode::SUCCESS)
}

fn start(console: bool) -> Result<ExitCode, AppError> {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(all(target_os = "linux", feature = "tty"))]
    if console
        && let Some(name) = std::env::args_os()
            .next()
            .and_then(|a| tty::handover::caught(&a))
    {
        let command = std::iter::once(name.into()).chain(std::env::args_os().skip(1));
        return Ok(tty::handover::run(command.collect(), true)?);
    }
    let first = arguments.first().map(String::as_str);
    match first {
        Some("--default-config") => {
            print!("{}", config::EXAMPLE);
            return Ok(ExitCode::SUCCESS);
        }
        Some("--sessions") => {
            sessions::print();
            return Ok(ExitCode::SUCCESS);
        }
        Some("--end") => {
            sessions::end(arguments.get(1).map_or("", String::as_str))?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(sessions::SERVE) => return Ok(sessions::serve(&arguments[1..])),
        Some(ON_DESKTOP) => {
            arguments.remove(0);
            return on_desktop(arguments);
        }
        _ => {}
    }
    if console {
        return on_console(arguments);
    }
    match first {
        Some(ON_CONSOLE) => {
            arguments.remove(0);
            on_console(arguments)
        }
        #[cfg(all(target_os = "linux", feature = "tty"))]
        Some(tty::guard::INNER) => on_console(arguments),
        _ => on_desktop(arguments),
    }
}

pub fn main(console: bool) -> ExitCode {
    match start(console) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("zestterm: {error}");
            ExitCode::FAILURE
        }
    }
}
