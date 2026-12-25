use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use input::LibinputInterface;
use libseat::{Device, Seat, SeatEvent};

use super::TtyError;

const START_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Session {
    seat: Rc<RefCell<Option<Seat>>>,
    events: Rc<RefCell<VecDeque<SeatEvent>>>,
    inputs: Rc<RefCell<HashMap<RawFd, Device>>>,
}

fn system(what: &'static str) -> impl Fn(std::io::Error) -> TtyError {
    move |error| TtyError::System(what, error)
}

fn errno(error: i32) -> std::io::Error {
    std::io::Error::from_raw_os_error(error)
}

impl Session {
    pub fn open() -> Result<Self, TtyError> {
        let events = Rc::new(RefCell::new(VecDeque::new()));
        let queue = events.clone();
        libseat::set_log_level(libseat::LogLevel::Silent);
        let seat = Seat::open(move |_, event| queue.borrow_mut().push_back(event))
            .map_err(|e| system("could not take over this console")(errno(e.0)))?;
        let session = Self {
            seat: Rc::new(RefCell::new(Some(seat))),
            events,
            inputs: Rc::default(),
        };
        let started = Instant::now();
        while !matches!(session.next_event(), Some(SeatEvent::Enable)) {
            if started.elapsed() > START_TIMEOUT {
                return Err(TtyError::NotActive);
            }
            session.dispatch(100)?;
        }
        Ok(session)
    }

    fn seat<T>(&self, action: impl FnOnce(&mut Seat) -> Result<T, i32>) -> std::io::Result<T> {
        match self.seat.borrow_mut().as_mut() {
            Some(seat) => action(seat).map_err(errno),
            None => Err(errno(libc::ENODEV)),
        }
    }

    pub fn shut(&self) {
        drop(self.seat.borrow_mut().take());
    }

    pub fn dispatch(&self, timeout: i32) -> Result<(), TtyError> {
        match self.seat(|seat| seat.dispatch(timeout).map_err(|e| e.0)) {
            Ok(_) => Ok(()),
            Err(e) if matches!(e.raw_os_error(), Some(libc::EINTR | libc::EAGAIN)) => Ok(()),
            Err(e) => Err(system("lost the console session")(e)),
        }
    }

    pub fn next_event(&self) -> Option<SeatEvent> {
        self.events.borrow_mut().pop_front()
    }

    pub fn poll_fd(&self) -> Result<RawFd, TtyError> {
        self.seat(|seat| seat.get_fd().map(|fd| fd.as_raw_fd()).map_err(|e| e.0))
            .map_err(system("lost the console session"))
    }

    pub fn name(&self) -> String {
        self.seat(|seat| Ok(seat.name().to_owned()))
            .unwrap_or_default()
    }

    pub fn release(&self) {
        let _ = self.seat(|seat| seat.disable().map_err(|e| e.0));
    }

    pub fn switch_to(&self, console: i32) {
        let _ = self.seat(|seat| seat.switch_session(console).map_err(|e| e.0));
    }

    pub fn open_card(&self, path: &Path) -> std::io::Result<Device> {
        self.seat(|seat| seat.open_device(&path).map_err(|e| e.0))
    }

    pub fn close(&self, device: Device) {
        let _ = self.seat(|seat| seat.close_device(device).map_err(|e| e.0));
    }
}

impl LibinputInterface for Session {
    fn open_restricted(&mut self, path: &Path, _flags: i32) -> Result<OwnedFd, i32> {
        let device = self
            .open_card(path)
            .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))?;
        let owned = duplicate(device.as_fd());
        match owned {
            Ok(owned) => {
                self.inputs.borrow_mut().insert(owned.as_raw_fd(), device);
                Ok(owned)
            }
            Err(error) => {
                self.close(device);
                Err(error.raw_os_error().unwrap_or(libc::EIO))
            }
        }
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        let device = self.inputs.borrow_mut().remove(&fd.as_raw_fd());
        drop(fd);
        if let Some(device) = device {
            self.close(device);
        }
    }
}

fn duplicate(fd: BorrowedFd<'_>) -> std::io::Result<OwnedFd> {
    fd.try_clone_to_owned()
}
