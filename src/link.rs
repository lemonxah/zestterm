use std::collections::HashMap;
use std::io::{self, BufReader, Read};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use zestterm_vt::{Colors, Terminal};

use crate::host::Waker;
use crate::pty::{GridSize, Launch, PtyError};
use crate::session::{Session, Shared, lock};
use crate::wire::{self, BUILD, Event, Request};

const PATIENCE: Duration = Duration::from_secs(10);
const CONNECTED: u8 = 0;
const TAKEN: u8 = 1;
const LOST: u8 = 2;

type Routes = Arc<Mutex<HashMap<u32, Arc<Shared>>>>;
type Answer = (u32, Result<i32, String>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    Taken,
    Lost,
}

pub struct Link {
    name: Option<String>,
    requests: Sender<Request>,
    writer: JoinHandle<()>,
    routes: Routes,
    answers: Receiver<Answer>,
    state: Arc<AtomicU8>,
    waker: Waker,
}

pub struct Restored {
    pub layout: Vec<u8>,
    pub panes: Vec<(u32, Session)>,
    pub next: u32,
}

pub fn same_build(stream: &mut UnixStream) -> io::Result<bool> {
    let mut build = [0; BUILD.len()];
    stream.read_exact(&mut build)?;
    Ok(build == BUILD.as_bytes())
}

struct Reader {
    from: BufReader<UnixStream>,
    routes: Routes,
    answers: Sender<Answer>,
    state: Arc<AtomicU8>,
    waker: Waker,
}

impl Reader {
    fn run(mut self) {
        let route = |routes: &Routes, id| lock(routes).get(&id).cloned();
        let end = loop {
            match wire::receive(&mut self.from) {
                Ok(Event::Output { id, bytes }) => {
                    if let Some(shared) = route(&self.routes, id) {
                        drop(shared.feed(&bytes));
                    }
                }
                Ok(Event::Closed { id }) => {
                    if let Some(shared) = lock(&self.routes).remove(&id) {
                        shared.close();
                    }
                }
                Ok(Event::Opened { id, pid }) => {
                    let _ = self.answers.send((id, Ok(pid)));
                }
                Ok(Event::Failed { id, message }) => {
                    let _ = self.answers.send((id, Err(message)));
                }
                Ok(Event::Taken) => break TAKEN,
                Ok(_) => {}
                Err(_) => break LOST,
            }
        };
        self.state.store(end, Ordering::Release);
        (self.waker)();
    }
}

impl Link {
    pub fn connect(stream: UnixStream, waker: Waker) -> io::Result<(Self, Restored)> {
        let mut to = stream.try_clone()?;
        let mut from = BufReader::with_capacity(64 * 1024, stream);
        wire::send(&mut to, &Request::Attach)?;
        let mut saved = Vec::new();
        let (name, layout, next) = loop {
            match wire::receive(&mut from)? {
                Event::Pane { id, pid, terminal } => {
                    let terminal =
                        Terminal::restore(&terminal).ok_or(io::ErrorKind::InvalidData)?;
                    saved.push((id, pid, terminal));
                }
                Event::Attached { name, layout, next } => break (name, layout, next),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        };
        let (requests, queue) = mpsc::channel::<Request>();
        let (reply, answers) = mpsc::channel();
        let state = Arc::new(AtomicU8::new(CONNECTED));
        let mut routes = HashMap::new();
        let mut panes = Vec::new();
        for (id, pid, terminal) in saved {
            let size = GridSize {
                cols: terminal.cols(),
                rows: terminal.rows(),
                width: 0,
                height: 0,
            };
            let shared = Shared::new(terminal, waker.clone());
            routes.insert(id, shared.clone());
            let session = Session::remote(id, pid, shared, size, requests.clone());
            panes.push((id, session));
        }
        let routes = Arc::new(Mutex::new(routes));
        let reader = Reader {
            from,
            routes: routes.clone(),
            answers: reply,
            state: state.clone(),
            waker: waker.clone(),
        };
        thread::Builder::new()
            .name("session-reader".into())
            .spawn(move || reader.run())?;
        let writer = thread::Builder::new()
            .name("session-writer".into())
            .spawn(move || {
                while let Ok(request) = queue.recv() {
                    let last = matches!(request, Request::Detach | Request::End);
                    if wire::send(&mut to, &request).is_err() || last {
                        break;
                    }
                }
            })?;
        let link = Self {
            name,
            requests,
            writer,
            routes,
            answers,
            state,
            waker,
        };
        let restored = Restored {
            layout,
            panes,
            next,
        };
        Ok((link, restored))
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn gone(&self) -> Option<Gone> {
        match self.state.load(Ordering::Acquire) {
            TAKEN => Some(Gone::Taken),
            LOST => Some(Gone::Lost),
            _ => None,
        }
    }

    pub fn open(
        &self,
        id: u32,
        launch: Launch,
        terminal: Terminal,
        size: GridSize,
        (scrollback, colors): (usize, Colors),
    ) -> Result<Session, PtyError> {
        let shared = Shared::new(terminal, self.waker.clone());
        lock(&self.routes).insert(id, shared.clone());
        let request = Request::Open {
            id,
            launch,
            size,
            scrollback,
            colors,
        };
        let _ = self.requests.send(request);
        let answer = loop {
            match self.answers.recv_timeout(PATIENCE) {
                Ok((answered, result)) if answered == id => break result,
                Ok(_) => {}
                Err(_) => break Err("the session does not answer".into()),
            }
        };
        match answer {
            Ok(pid) => {
                let requests = self.requests.clone();
                Ok(Session::remote(id, pid, shared, size, requests))
            }
            Err(message) => {
                lock(&self.routes).remove(&id);
                Err(PtyError::Session(message))
            }
        }
    }

    pub fn save(&self, layout: Vec<u8>) {
        let _ = self.requests.send(Request::Layout(layout));
    }

    pub fn finish(self, last: Request) {
        let _ = self.requests.send(last);
        drop(self.requests);
        let _ = self.writer.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::time::Instant;

    use crate::server::{Claim, serve};
    use crate::wire::{Info, State};

    const SIZE: GridSize = GridSize {
        cols: 40,
        rows: 10,
        width: 400,
        height: 200,
    };

    struct Running {
        path: PathBuf,
        server: Option<JoinHandle<()>>,
    }

    fn quiet() -> Waker {
        Arc::new(|| {})
    }

    fn start(name: &str, keep_lost: Duration) -> (Running, Link) {
        let file = format!("zestterm-link-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&path);
        let claim = Claim {
            name: name.to_owned(),
            path: path.clone(),
            listener: UnixListener::bind(&path).unwrap(),
        };
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || serve(theirs, Some(claim), keep_lost));
        assert!(same_build(&mut ours).unwrap());
        let (link, restored) = Link::connect(ours, quiet()).unwrap();
        assert!(restored.panes.is_empty());
        let server = Some(server);
        (Running { path, server }, link)
    }

    impl Running {
        fn stream(&self) -> UnixStream {
            let mut stream = UnixStream::connect(&self.path).unwrap();
            assert!(same_build(&mut stream).unwrap());
            stream
        }

        fn attach(&self) -> (Link, Restored) {
            Link::connect(self.stream(), quiet()).unwrap()
        }

        fn info(&self) -> Info {
            let mut stream = self.stream();
            wire::send(&mut stream, &Request::Info).unwrap();
            match wire::receive(&mut stream).unwrap() {
                Event::Info(info) => info,
                _ => panic!("expected information"),
            }
        }

        fn ends(&mut self) {
            let server = self.server.take().unwrap();
            until("the server ends", || server.is_finished());
            assert!(!self.path.exists());
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn open(link: &Link, id: u32, script: &str) -> Result<Session, PtyError> {
        let program = ["/bin/sh", "-c", script].map(str::to_owned);
        let terminal = Terminal::new(SIZE.cols, SIZE.rows, 100);
        let launch = Launch::new(&program, None);
        link.open(id, launch, terminal, SIZE, (100, Colors::default()))
    }

    fn text(session: &Session) -> String {
        let terminal = session.terminal();
        let rows: Vec<String> = (0..terminal.rows()).map(|r| terminal.row_text(r)).collect();
        rows.join("\n")
    }

    fn shows(session: &Session, wanted: &str) {
        until(&format!("{wanted:?} is shown"), || {
            text(session).contains(wanted)
        });
    }

    const ECHO: &str = "while read line; do echo \"<$line>\"; done";

    #[test]
    fn a_detached_session_keeps_running_and_comes_back() {
        let (mut running, link) = start("detach", Duration::from_secs(60));
        let first = open(&link, 1, ECHO).unwrap();
        let _second = open(&link, 2, "sleep 0.3; echo later; sleep 60").unwrap();
        first.write(b"one\n".to_vec());
        shows(&first, "<one>");
        let before = text(&first);
        link.save(vec![1, 2, 3]);
        link.finish(Request::Detach);
        until("it is detached", || running.info().state == State::Detached);
        thread::sleep(Duration::from_millis(500));

        let (link, restored) = running.attach();
        assert_eq!(link.name(), Some("detach"));
        assert_eq!(restored.layout, [1, 2, 3]);
        assert_eq!(restored.next, 3);
        assert_eq!(running.info().state, State::Attached);
        let [(1, first), (2, second)] = &restored.panes[..] else {
            panic!("expected two panes");
        };
        assert_eq!(text(first), before);
        assert!(text(second).contains("later"));
        first.write(b"two\n".to_vec());
        shows(first, "<two>");
        link.finish(Request::End);
        running.ends();
    }

    #[test]
    fn a_session_moves_to_whoever_attaches_last() {
        let (mut running, first) = start("move", Duration::from_secs(60));
        let session = open(&first, 1, ECHO).unwrap();
        let (second, restored) = running.attach();
        until("the first is told", || first.gone() == Some(Gone::Taken));
        session.write(b"lost\n".to_vec());
        restored.panes[0].1.write(b"kept\n".to_vec());
        shows(&restored.panes[0].1, "<kept>");
        assert!(!text(&restored.panes[0].1).contains("lost"));
        assert_eq!(running.info().state, State::Attached);
        second.finish(Request::End);
        running.ends();
    }

    #[test]
    fn a_lost_session_ends_after_a_while() {
        let (mut running, _link) = start("lost", Duration::from_millis(300));
        let mut stream = running.stream();
        wire::send(&mut stream, &Request::Attach).unwrap();
        until("it is attached", || running.info().seconds == 0);
        drop(stream);
        running.ends();
    }

    #[test]
    fn a_detached_session_ends_with_its_last_shell() {
        let (mut running, link) = start("last", Duration::from_secs(60));
        let _session = open(&link, 1, "sleep 0.4").unwrap();
        link.finish(Request::Detach);
        running.ends();
    }

    #[test]
    fn shells_that_end_or_fail_are_reported() {
        let (mut running, link) = start("report", Duration::from_secs(60));
        let ending = open(&link, 1, "exit").unwrap();
        until("the shell ends", || ending.closed());
        let launch = Launch::new(&["/no/such/program".to_owned()], None);
        let terminal = Terminal::new(10, 5, 0);
        let failed = link.open(2, launch, terminal, SIZE, (0, Colors::default()));
        assert!(matches!(failed, Err(PtyError::Session(_))));
        assert_eq!(link.gone(), None);
        let closing = open(&link, 3, "sleep 60").unwrap();
        closing.close();
        until("the pane is gone", || running.info().programs.is_empty());
        link.finish(Request::End);
        running.ends();
    }

    #[test]
    fn a_client_that_stops_reading_can_be_replaced() {
        let (mut running, _first) = start("stuck", Duration::from_secs(60));
        let mut stuck = running.stream();
        wire::send(&mut stuck, &Request::Attach).unwrap();
        let program = ["/bin/sh", "-c", "yes; sleep 60"].map(str::to_owned);
        let request = Request::Open {
            id: 1,
            launch: Launch::new(&program, None),
            size: SIZE,
            scrollback: 10,
            colors: Colors::default(),
        };
        wire::send(&mut stuck, &request).unwrap();
        thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        let (link, restored) = running.attach();
        assert!(start.elapsed() < Duration::from_secs(5));
        shows(&restored.panes[0].1, "y");
        link.finish(Request::End);
        running.ends();
    }
}
