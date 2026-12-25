use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::host::Waker;

const SHORTEST_PAUSE: Duration = Duration::from_millis(300);
const LONGEST_PAUSE: Duration = Duration::from_secs(10);
const PAUSE_PER_RUN: u32 = 10;
const SHORT_COMMIT: usize = 7;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Repository {
    pub root: PathBuf,
    pub head: String,
    pub operation: Option<&'static str>,
    pub ahead: usize,
    pub behind: usize,
    pub conflicts: usize,
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
}

struct Answer {
    repository: Option<Repository>,
    took: Duration,
}

struct Worker {
    ask: Sender<PathBuf>,
    answers: Receiver<Answer>,
}

pub struct Git {
    waker: Waker,
    worker: Option<Worker>,
    directory: Option<PathBuf>,
    repository: Option<Repository>,
    pause: Duration,
    refresh_at: Option<Instant>,
}

fn locate(directory: &Path) -> Option<(PathBuf, PathBuf)> {
    directory.ancestors().find_map(|root| {
        let entry = root.join(".git");
        if entry.is_dir() {
            return Some((root.to_owned(), entry));
        }
        let text = std::fs::read_to_string(&entry).ok()?;
        let target = text.strip_prefix("gitdir:")?.trim();
        Some((root.to_owned(), root.join(target)))
    })
}

fn operation(directory: &Path) -> Option<&'static str> {
    [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("BISECT_LOG", "bisect"),
    ]
    .into_iter()
    .find(|(name, _)| directory.join(name).exists())
    .map(|(_, label)| label)
}

fn parse(text: &str) -> Option<Repository> {
    let mut repository = Repository::default();
    let mut commit = "";
    for line in text.lines() {
        let Some((kind, rest)) = line.split_once(' ') else {
            continue;
        };
        match kind {
            "#" => match rest.split_once(' ') {
                Some(("branch.oid", oid)) => commit = oid,
                Some(("branch.head", head)) => repository.head = head.to_owned(),
                Some(("branch.ab", counts)) => {
                    let mut counts = counts
                        .split(' ')
                        .map(|count| count.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                    repository.ahead = counts.next().unwrap_or(0);
                    repository.behind = counts.next().unwrap_or(0);
                }
                _ => {}
            },
            "1" | "2" => {
                let mut states = rest.chars().map(|state| usize::from(state != '.'));
                repository.staged += states.next().unwrap_or(0);
                repository.modified += states.next().unwrap_or(0);
            }
            "u" => repository.conflicts += 1,
            "?" => repository.untracked += 1,
            _ => {}
        }
    }
    if repository.head == "(detached)" {
        repository.head = commit.chars().take(SHORT_COMMIT).collect();
    }
    (!repository.head.is_empty()).then_some(repository)
}

fn read(directory: &Path) -> Option<Repository> {
    let (root, git_directory) = locate(directory)?;
    let output = Command::new("git")
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(["status", "--porcelain=v2", "--branch"])
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(Repository {
        root,
        operation: operation(&git_directory),
        ..parse(&String::from_utf8_lossy(&output.stdout))?
    })
}

impl Worker {
    fn start(waker: Waker) -> Option<Self> {
        let (ask, questions) = mpsc::channel::<PathBuf>();
        let (reply, answers) = mpsc::channel();
        thread::Builder::new()
            .name("git-status".into())
            .spawn(move || {
                while let Ok(first) = questions.recv() {
                    let directory = questions.try_iter().last().unwrap_or(first);
                    let started = Instant::now();
                    let repository = read(&directory);
                    let took = started.elapsed();
                    if reply.send(Answer { repository, took }).is_err() {
                        break;
                    }
                    waker();
                }
            })
            .ok()?;
        Some(Self { ask, answers })
    }
}

impl Git {
    pub fn new(waker: Waker) -> Self {
        Self {
            waker,
            worker: None,
            directory: None,
            repository: None,
            pause: SHORTEST_PAUSE,
            refresh_at: None,
        }
    }

    fn ask(&mut self) {
        self.refresh_at = None;
        let Some(directory) = &self.directory else {
            return;
        };
        if self.worker.is_none() {
            self.worker = Worker::start(self.waker.clone());
        }
        if let Some(worker) = &self.worker {
            let _ = worker.ask.send(directory.clone());
        }
    }

    pub fn visit(&mut self, directory: Option<&Path>) {
        if directory.is_some() && directory != self.directory.as_deref() {
            self.directory = directory.map(Path::to_owned);
            self.ask();
        }
    }

    pub fn forget(&mut self) {
        self.directory = None;
        self.repository = None;
        self.refresh_at = None;
    }

    pub fn touch(&mut self) {
        if self.directory.is_some() {
            self.refresh_at
                .get_or_insert_with(|| Instant::now() + self.pause);
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        if self.refresh_at.is_some_and(|at| now >= at) {
            self.ask();
        }
        self.refresh_at
    }

    pub fn collect(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let Some(answer) = worker.answers.try_iter().last() else {
            return false;
        };
        self.pause = (answer.took * PAUSE_PER_RUN).clamp(SHORTEST_PAUSE, LONGEST_PAUSE);
        if self.directory.is_none() || self.repository == answer.repository {
            return false;
        }
        self.repository = answer.repository;
        true
    }

    pub fn repository(&self) -> Option<&Repository> {
        let directory = self.directory.as_ref()?;
        self.repository
            .as_ref()
            .filter(|repository| directory.starts_with(&repository.root))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let name = format!("zestterm-git-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            let scratch = Self(fs::canonicalize(path).unwrap());
            scratch.git(&["init", "-q", "-b", "trunk"]);
            scratch
        }

        fn git(&self, args: &[&str]) {
            let output = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&self.0)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join(name), text).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn counts_come_from_porcelain_output() {
        let text = "# branch.oid 0123456789abcdef\n\
                    # branch.head main\n\
                    # branch.upstream origin/main\n\
                    # branch.ab +2 -3\n\
                    1 M. N... 100644 100644 100644 a b staged\n\
                    1 .M N... 100644 100644 100644 a b modified\n\
                    2 RM N... 100644 100644 100644 a b R100 new\told\n\
                    u UU N... 100644 100644 100644 100644 a b c both\n\
                    ? new file\n";
        let expected = Repository {
            head: "main".into(),
            ahead: 2,
            behind: 3,
            conflicts: 1,
            staged: 2,
            modified: 2,
            untracked: 1,
            ..Repository::default()
        };
        assert_eq!(parse(text), Some(expected));
        assert_eq!(parse(""), None);
    }

    #[test]
    fn a_detached_head_shows_the_commit() {
        let text = "# branch.oid 0123456789abcdef\n# branch.head (detached)\n";
        assert_eq!(parse(text).unwrap().head, "0123456");
    }

    #[test]
    fn a_repository_is_read_from_a_directory_inside_it() {
        let scratch = Scratch::new("read");
        scratch.write("a", "1");
        scratch.write("b", "1");
        scratch.git(&["add", "."]);
        scratch.git(&["commit", "-q", "-m", "one"]);
        scratch.write("a", "changed");
        scratch.write("c", "1");
        scratch.git(&["add", "c"]);
        scratch.write("d", "1");
        let inside = scratch.0.join("deep/er");
        fs::create_dir_all(&inside).unwrap();
        let expected = Repository {
            root: scratch.0.clone(),
            head: "trunk".into(),
            staged: 1,
            modified: 1,
            untracked: 1,
            ..Repository::default()
        };
        assert_eq!(read(&inside), Some(expected));
    }

    #[test]
    fn a_stopped_merge_is_named() {
        let scratch = Scratch::new("merge");
        scratch.write("a", "1");
        scratch.git(&["add", "."]);
        scratch.git(&["commit", "-q", "-m", "one"]);
        scratch.git(&["checkout", "-q", "-b", "other"]);
        scratch.write("a", "2");
        scratch.git(&["commit", "-q", "-a", "-m", "two"]);
        scratch.git(&["checkout", "-q", "trunk"]);
        scratch.write("a", "3");
        scratch.git(&["commit", "-q", "-a", "-m", "three"]);
        let merge = Command::new("git")
            .args(["merge", "-q", "other"])
            .current_dir(&scratch.0)
            .output()
            .unwrap();
        assert!(!merge.status.success());
        let repository = read(&scratch.0).unwrap();
        assert_eq!(repository.operation, Some("merge"));
        assert_eq!(repository.conflicts, 1);
    }

    #[test]
    #[cfg(unix)]
    fn programs_named_by_the_repository_are_not_run() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("monitor");
        scratch.write("a", "1");
        scratch.git(&["add", "."]);
        let hook = scratch.0.join("hook.sh");
        scratch.write("hook.sh", "#!/bin/sh\ntouch ran\n");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        scratch.git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
        assert!(read(&scratch.0).is_some());
        assert!(!scratch.0.join("ran").exists());
    }

    #[test]
    fn answers_follow_the_directory() {
        let scratch = Scratch::new("follow");
        let (woken, wakes) = mpsc::channel();
        let mut git = Git::new(Arc::new(move || {
            let _ = woken.send(());
        }));
        let wait = || wakes.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!git.collect());
        git.visit(Some(&scratch.0));
        wait();
        assert!(git.collect());
        assert_eq!(git.repository().unwrap().untracked, 0);

        scratch.write("a", "1");
        git.touch();
        let at = git.tick(Instant::now()).unwrap();
        assert_eq!(git.tick(at), None);
        wait();
        assert!(git.collect());
        assert_eq!(git.repository().unwrap().untracked, 1);

        git.visit(None);
        assert!(git.repository().is_some());
        git.visit(Some(Path::new("/")));
        assert_eq!(git.repository(), None);
    }
}
