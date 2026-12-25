use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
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

fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(["-c", "safe.bareRepository=explicit"])
        .current_dir(root)
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn answer(command: &mut Command) -> Option<Vec<u8>> {
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}

fn untrusted_filters(settings: &[u8]) -> BTreeSet<&[u8]> {
    let mut fields = settings.split(|byte| *byte == 0);
    let mut names = BTreeSet::new();
    let mut untrusted = false;
    while let (Some(scope), Some(key)) = (fields.next(), fields.next()) {
        let filter = key.strip_prefix(b"filter.");
        if !matches!(scope, b"system" | b"global" | b"command") {
            untrusted |= filter.is_some() || key.starts_with(b"lfs.extension.");
        }
        if let Some(rest) = filter
            && let Some(end) = rest.iter().rposition(|byte| *byte == b'.')
        {
            names.insert(&rest[..end]);
        }
    }
    if untrusted { names } else { BTreeSet::new() }
}

fn read(directory: &Path) -> Option<Repository> {
    let (root, git_directory) = locate(directory)?;
    let settings =
        answer(git(&root).args(["config", "--list", "--null", "--name-only", "--show-scope"]))?;
    let mut status = git(&root);
    status.args(["status", "--porcelain=v2", "--branch"]);
    status.arg("--ignore-submodules=dirty");
    let mut count = 0;
    for name in untrusted_filters(&settings) {
        for (variable, value) in [("clean", ""), ("process", ""), ("required", "false")] {
            let key = [b"filter.", name, b".", variable.as_bytes()].concat();
            status
                .env(format!("GIT_CONFIG_KEY_{count}"), OsString::from_vec(key))
                .env(format!("GIT_CONFIG_VALUE_{count}"), value);
            count += 1;
        }
    }
    if count > 0 {
        status.env("GIT_CONFIG_COUNT", count.to_string());
    }
    let output = answer(&mut status)?;
    Some(Repository {
        root,
        operation: operation(&git_directory),
        ..parse(&String::from_utf8_lossy(&output))?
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
    use std::process::Output;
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

        fn run(&self, args: &[&str]) -> Output {
            Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&self.0)
                .output()
                .unwrap()
        }

        fn git(&self, args: &[&str]) {
            let output = self.run(args);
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
        assert!(!scratch.run(&["merge", "-q", "other"]).status.success());
        let repository = read(&scratch.0).unwrap();
        assert_eq!(repository.operation, Some("merge"));
        assert_eq!(repository.conflicts, 1);
    }

    fn age(path: &Path) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
    }

    fn with_a_commit(name: &str) -> (Scratch, String) {
        let scratch = Scratch::new(name);
        scratch.write("a", "1");
        scratch.git(&["add", "."]);
        scratch.git(&["commit", "-q", "-m", "one"]);
        let program = format!("touch '{}'; cat", scratch.0.join("ran").display());
        (scratch, program)
    }

    #[test]
    fn a_file_monitor_of_the_repository_is_not_run() {
        let (scratch, program) = with_a_commit("monitor");
        scratch.git(&["config", "core.fsmonitor", &program]);
        assert!(read(&scratch.0).is_some());
        assert!(!scratch.0.join("ran").exists());
    }

    #[test]
    fn filters_of_the_repository_are_not_run() {
        for (name, variable) in [("plain", "clean"), ("a=b.c", "clean"), ("plain", "process")] {
            let (scratch, program) = with_a_commit("filter");
            let set = |key: &str, value: &str| {
                scratch.git(&["config", &format!("filter.{name}.{key}"), value]);
            };
            set(variable, &program);
            set("required", "true");
            scratch.write(".git/info/attributes", &format!("a filter={name}\n"));
            age(&scratch.0.join("a"));
            let repository = read(&scratch.0).unwrap();
            assert!(!scratch.0.join("ran").exists(), "{name} {variable}");
            assert_eq!(repository.modified, 0);
        }
    }

    #[test]
    fn filters_of_submodules_are_not_run() {
        let (scratch, program) = with_a_commit("outer");
        let (inner, _) = with_a_commit("inner");
        inner.git(&["config", "filter.x.clean", &program]);
        inner.write(".git/info/attributes", "a filter=x\n");
        let inside = scratch.0.join("inner");
        fs::rename(&inner.0, &inside).unwrap();
        scratch.git(&["add", "inner"]);
        scratch.git(&["commit", "-q", "-m", "two"]);
        age(&inside.join("a"));
        assert_eq!(read(&scratch.0).unwrap().modified, 0);
        assert!(!scratch.0.join("ran").exists());
    }

    #[test]
    fn a_repository_stored_as_plain_files_is_not_read() {
        let (scratch, program) = with_a_commit("bare");
        let (inner, _) = with_a_commit("planted");
        inner.git(&["config", "core.fsmonitor", &program]);
        inner.git(&["config", "core.worktree", inner.0.to_str().unwrap()]);
        let planted = scratch.0.join("planted");
        fs::rename(inner.0.join(".git"), &planted).unwrap();
        let repository = read(&planted).unwrap();
        assert_eq!(repository.root, scratch.0);
        assert_eq!(repository.untracked, 1);
        assert!(!scratch.0.join("ran").exists());
    }

    #[test]
    fn missing_objects_are_not_fetched() {
        let (scratch, program) = with_a_commit("partial");
        let tree = scratch.run(&["rev-parse", "HEAD^{tree}"]).stdout;
        let tree = String::from_utf8(tree).unwrap();
        for (key, value) in [
            ("core.repositoryFormatVersion", "1"),
            ("extensions.partialClone", "origin"),
            ("protocol.file.allow", "always"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.uploadPack", &program),
            ("remote.origin.url", scratch.0.to_str().unwrap()),
        ] {
            scratch.git(&["config", key, value]);
        }
        let (folder, file) = tree.trim().split_at(2);
        fs::remove_file(scratch.0.join(".git/objects").join(folder).join(file)).unwrap();
        read(&scratch.0);
        assert!(!scratch.0.join("ran").exists());
    }

    #[test]
    fn filters_are_trusted_unless_the_repository_adds_commands() {
        let global = b"global\0filter.lfs.clean\0global\0filter.lfs.process\0";
        assert!(untrusted_filters(global).is_empty());
        let harmless = [&global[..], b"local\0lfs.repositoryformatversion\0"].concat();
        assert!(untrusted_filters(&harmless).is_empty());
        let extension = [&global[..], b"local\0lfs.extension.x.clean\0"].concat();
        assert_eq!(untrusted_filters(&extension), [&b"lfs"[..]].into());
        let own = [&global[..], b"worktree\0filter.a.b.clean\0"].concat();
        assert_eq!(untrusted_filters(&own), [&b"a.b"[..], b"lfs"].into());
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
