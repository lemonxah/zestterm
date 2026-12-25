use std::collections::BTreeMap;
use std::io::{self, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use zestterm_vt::Terminal;

use crate::process;
use crate::pty::{GridSize, Launch, Pty};
use crate::session::lock;
use crate::wire::{self, BUILD, Event, Info, Request, State};

const COMPACT_DELAY: Duration = Duration::from_secs(1);
const CHECK_PAUSE: Duration = Duration::from_secs(60);
const ATTACH_PATIENCE: Duration = Duration::from_secs(10);
const WORTH_TRIMMING: usize = 200;

pub struct Claim {
    pub name: String,
    pub path: PathBuf,
    pub listener: UnixListener,
}

struct Pane {
    terminal: Arc<Mutex<Terminal>>,
    pty: Pty,
}

struct Current {
    serial: u64,
    state: State,
    since: Instant,
    stream: Option<UnixStream>,
}

enum Tick {
    Output,
    State(State),
    End,
}

struct Server {
    name: Option<String>,
    current: Mutex<Current>,
    panes: Mutex<BTreeMap<u32, Pane>>,
    client: Mutex<Option<UnixStream>>,
    layout: Mutex<Vec<u8>>,
    next: AtomicU32,
    busy: AtomicBool,
    clock: Sender<Tick>,
}

impl Server {
    fn tell(&self, event: &Event) {
        let mut client = lock(&self.client);
        if let Some(stream) = &mut *client
            && wire::send(stream, event).is_err()
        {
            *client = None;
        }
    }

    fn output(&self, id: u32, terminal: &Mutex<Terminal>, bytes: &[u8]) -> Vec<u8> {
        let mut terminal = lock(terminal);
        terminal.feed(bytes);
        let reply = terminal.take_replies();
        drop(terminal.take_events());
        self.tell(&Event::Output {
            id,
            bytes: bytes.to_vec(),
        });
        drop(terminal);
        if !self.busy.swap(true, Ordering::AcqRel) {
            let _ = self.clock.send(Tick::Output);
        }
        reply
    }

    fn ended(&self, id: u32) {
        let pane = lock(&self.panes).remove(&id);
        drop(pane);
        self.tell(&Event::Closed { id });
        self.end_when_unused();
    }

    fn end_when_unused(&self) {
        let unused = lock(&self.current).stream.is_none() && lock(&self.panes).is_empty();
        if unused {
            let _ = self.clock.send(Tick::End);
        }
    }

    fn open(self: &Arc<Self>, id: u32, launch: &Launch, size: GridSize, mut terminal: Terminal) {
        terminal.set_pixel_size(size.width, size.height);
        let terminal = Arc::new(Mutex::new(terminal));
        let mut panes = lock(&self.panes);
        let (feeding, ending, shown) = (self.clone(), self.clone(), terminal.clone());
        let result = Pty::spawn(
            launch,
            size,
            move |bytes| feeding.output(id, &shown, bytes),
            move || ending.ended(id),
        );
        let event = match result {
            Ok(pty) => {
                let pid = pty.pid;
                panes.insert(id, Pane { terminal, pty });
                Event::Opened { id, pid }
            }
            Err(error) => Event::Failed {
                id,
                message: error.to_string(),
            },
        };
        drop(panes);
        self.tell(&event);
    }

    fn change(&self, id: u32, change: impl FnOnce(&mut Terminal), size: Option<GridSize>) {
        let panes = lock(&self.panes);
        let Some(pane) = panes.get(&id) else { return };
        let reply = {
            let mut terminal = lock(&pane.terminal);
            change(&mut terminal);
            terminal.take_replies()
        };
        if !reply.is_empty() {
            pane.pty.write(reply);
        }
        if let Some(size) = size {
            pane.pty.resize(size);
        }
    }

    fn handle(self: &Arc<Self>, request: Request) {
        match request {
            Request::Open {
                id,
                launch,
                size,
                scrollback,
                colors,
            } => {
                self.next.fetch_max(id + 1, Ordering::AcqRel);
                let mut terminal = Terminal::new(size.cols, size.rows, scrollback);
                terminal.set_colors(colors);
                self.open(id, &launch, size, terminal);
            }
            Request::Input { id, bytes } => {
                if let Some(pane) = lock(&self.panes).get(&id) {
                    pane.pty.write(bytes);
                }
            }
            Request::Resize { id, size } => {
                let resize = |terminal: &mut Terminal| {
                    terminal.resize(size.cols, size.rows);
                    terminal.set_pixel_size(size.width, size.height);
                };
                self.change(id, resize, Some(size));
            }
            Request::Colors { id, colors } => self.change(id, |t| t.set_colors(colors), None),
            Request::Scrollback { id, limit } => {
                self.change(id, |t| t.set_scrollback(limit), None);
            }
            Request::Close { id } => {
                let pane = lock(&self.panes).remove(&id);
                drop(pane);
            }
            Request::Layout(layout) => *lock(&self.layout) = layout,
            Request::Info | Request::Attach | Request::Detach | Request::End => {}
        }
    }

    fn info(&self) -> Info {
        let (state, seconds) = {
            let current = lock(&self.current);
            (current.state, current.since.elapsed().as_secs())
        };
        let programs = lock(&self.panes)
            .values()
            .filter_map(|pane| {
                let pid = process::foreground(pane.pty.pid).unwrap_or(pane.pty.pid);
                process::name(pid)
            })
            .collect();
        Info {
            state,
            seconds,
            programs,
        }
    }

    fn attach(&self, stream: &UnixStream) -> io::Result<u64> {
        let mut current = lock(&self.current);
        if let Some(old) = current.stream.take() {
            if let Ok(mut client) = self.client.try_lock()
                && let Some(client) = &mut *client
            {
                let _ = client.set_write_timeout(Some(Duration::from_secs(1)));
                let _ = wire::send(client, &Event::Taken);
            }
            let _ = old.shutdown(Shutdown::Both);
        }
        current.serial += 1;
        current.state = State::Attached;
        current.since = Instant::now();
        let panes = lock(&self.panes);
        let terminals: Vec<MutexGuard<Terminal>> =
            panes.values().map(|pane| lock(&pane.terminal)).collect();
        let mut client = lock(&self.client);
        let mut out = stream.try_clone()?;
        out.set_write_timeout(Some(ATTACH_PATIENCE))?;
        for ((id, pane), terminal) in panes.iter().zip(&terminals) {
            let event = Event::Pane {
                id: *id,
                pid: pane.pty.pid,
                terminal: terminal.save(),
            };
            wire::send(&mut out, &event)?;
        }
        let event = Event::Attached {
            name: self.name.clone(),
            layout: lock(&self.layout).clone(),
            next: self.next.load(Ordering::Acquire),
        };
        wire::send(&mut out, &event)?;
        out.set_write_timeout(None)?;
        current.stream = Some(stream.try_clone()?);
        *client = Some(out);
        let _ = self.clock.send(Tick::State(State::Attached));
        Ok(current.serial)
    }

    fn left(&self, serial: u64, state: State) {
        let mut current = lock(&self.current);
        if current.serial != serial {
            return;
        }
        current.stream = None;
        current.state = state;
        current.since = Instant::now();
        *lock(&self.client) = None;
        let _ = self.clock.send(Tick::State(state));
        drop(current);
        self.end_when_unused();
    }

    fn connection(self: &Arc<Self>, mut stream: UnixStream) -> io::Result<()> {
        stream.write_all(BUILD.as_bytes())?;
        let mut from = BufReader::new(stream.try_clone()?);
        match wire::receive(&mut from)? {
            Request::Info => return wire::send(&mut stream, &Event::Info(self.info())),
            Request::Attach => {}
            Request::End => {
                let _ = self.clock.send(Tick::End);
                return Ok(());
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
        let serial = match self.attach(&stream) {
            Ok(serial) => serial,
            Err(error) => {
                let serial = lock(&self.current).serial;
                self.left(serial, State::Lost);
                return Err(error);
            }
        };
        loop {
            match wire::receive(&mut from) {
                Ok(Request::Detach) => {
                    self.left(serial, State::Detached);
                    return Ok(());
                }
                Ok(Request::End) => {
                    let _ = self.clock.send(Tick::End);
                    return Ok(());
                }
                Ok(request) => self.handle(request),
                Err(_) => {
                    self.left(serial, State::Lost);
                    return Ok(());
                }
            }
        }
    }

    fn compact(&self) {
        self.busy.store(false, Ordering::Release);
        let terminals: Vec<_> = lock(&self.panes)
            .values()
            .map(|pane| pane.terminal.clone())
            .collect();
        let count: usize = terminals.iter().map(|t| lock(t).compact()).sum();
        if count > WORTH_TRIMMING {
            process::give_back_memory();
        }
    }

    fn run_clock(&self, ticks: &Receiver<Tick>, path: Option<PathBuf>, keep_lost: Duration) {
        let mut compact_at: Option<Instant> = None;
        let mut end_at: Option<Instant> = None;
        let mut check_at: Option<Instant> = None;
        loop {
            let next = [compact_at, end_at, check_at].into_iter().flatten().min();
            let tick = match next {
                Some(at) => ticks.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => ticks.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let now = Instant::now();
            match tick {
                Ok(Tick::Output) => compact_at = Some(now + COMPACT_DELAY),
                Ok(Tick::State(State::Attached)) => (end_at, check_at) = (None, None),
                Ok(Tick::State(state)) => {
                    if path.is_none() {
                        return;
                    }
                    end_at = (state == State::Lost).then(|| now + keep_lost);
                    check_at = Some(now + CHECK_PAUSE);
                }
                Ok(Tick::End) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let due = |at: Option<Instant>| at.is_some_and(|at| now >= at);
            if due(compact_at) {
                compact_at = None;
                self.compact();
            }
            if due(end_at) {
                return;
            }
            if due(check_at) {
                if path.as_ref().is_some_and(|path| !path.exists()) {
                    return;
                }
                check_at = Some(now + CHECK_PAUSE);
            }
        }
    }
}

pub fn serve(first: UnixStream, claim: Option<Claim>, keep_lost: Duration) {
    let (clock, ticks) = mpsc::channel();
    let (name, path, listener) = match claim {
        Some(claim) => (Some(claim.name), Some(claim.path), Some(claim.listener)),
        None => (None, None, None),
    };
    let server = Arc::new(Server {
        name,
        current: Mutex::new(Current {
            serial: 0,
            state: State::Lost,
            since: Instant::now(),
            stream: None,
        }),
        panes: Mutex::new(BTreeMap::new()),
        client: Mutex::new(None),
        layout: Mutex::new(Vec::new()),
        next: AtomicU32::new(1),
        busy: AtomicBool::new(false),
        clock,
    });
    let starting = server.clone();
    thread::spawn(move || {
        let _ = starting.connection(first);
        starting.end_when_unused();
    });
    if let Some(listener) = listener {
        let accepting = server.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = accepting.clone();
                thread::spawn(move || server.connection(stream));
            }
        });
    }
    server.run_clock(&ticks, path.clone(), keep_lost);
    if let Some(path) = path {
        let _ = std::fs::remove_file(path);
    }
    let panes = std::mem::take(&mut *lock(&server.panes));
    drop(panes);
}
