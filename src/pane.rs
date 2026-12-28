use std::collections::VecDeque;
use std::time::{Duration, Instant};

use zestterm_vt::{Point, Selection, SelectionKind, Terminal, ViAction, ViKey, ViMode, word_at};

use crate::animate::{self, Scroll};
use crate::config::AnimationConfig;
use crate::keys;
use crate::layout::Rect;
use crate::pty::GridSize;
use crate::session::Session;

pub const SYNC_TIMEOUT: Duration = Duration::from_millis(150);
const ANSWER_TIMEOUT: Duration = Duration::from_millis(500);
const REDRAW_TIME: Duration = Duration::from_millis(60);

pub type CellAt = (usize, usize);

pub struct Pane {
    pub session: Session,
    pub area: Rect,
    pub vi: Option<ViMode>,
    pub selection: Option<Selection>,
    pub alternate: bool,
    pub lag: f32,
    scroll: Scroll,
    rung: Option<Instant>,
    view_top: usize,
    sync_since: Option<Instant>,
    keys: VecDeque<ViKey>,
    edited_until: Option<Instant>,
    register: String,
}

fn point(terminal: &Terminal, cell: CellAt) -> Point {
    Point {
        line: terminal.view_top() + cell.1,
        col: cell.0,
    }
}

impl Pane {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            area: Rect::default(),
            vi: None,
            selection: None,
            alternate: false,
            lag: 0.0,
            scroll: Scroll::default(),
            rung: None,
            view_top: 0,
            sync_since: None,
            keys: VecDeque::new(),
            edited_until: None,
            register: String::new(),
        }
    }

    pub fn settle(&mut self, now: Instant, animation: &AnimationConfig) -> bool {
        let mut terminal = self.session.terminal();
        if terminal.modes().synchronized {
            let since = *self.sync_since.get_or_insert_with(Instant::now);
            if since.elapsed() < SYNC_TIMEOUT {
                return false;
            }
            terminal.end_synchronized();
        }
        self.sync_since = None;
        if terminal.on_alternate_screen() != self.alternate {
            self.alternate = !self.alternate;
            self.vi = None;
            self.selection = None;
        }
        if let Some(vi) = &mut self.vi {
            terminal.set_view_top(self.view_top);
            if self.edited_until.is_none() {
                vi.clamp(&terminal);
            }
        }
        let time = animation.time(animation.scroll);
        self.lag = self.scroll.follow(now, &terminal, time);
        true
    }

    pub fn ring(&mut self, now: Instant, animation: &AnimationConfig) -> bool {
        let time = animation.time(animation.bell);
        let rings = !time.is_zero() && self.rung.is_none_or(|since| now >= since + time);
        if rings {
            self.rung = Some(now);
        }
        rings
    }

    pub fn flash(&self, now: Instant, animation: &AnimationConfig) -> f32 {
        animate::flash(self.rung, now, animation.time(animation.bell))
    }

    pub fn moves_until(&self, animation: &AnimationConfig) -> Option<Instant> {
        let time = animation.time(animation.bell);
        self.scroll.end().max(self.rung.map(|since| since + time))
    }

    pub fn sync_deadline(&self) -> Option<Instant> {
        self.sync_since.map(|since| since + SYNC_TIMEOUT)
    }

    pub fn place(&mut self, area: Rect, size: GridSize) {
        self.area = area;
        if self.session.resize(size) {
            self.selection = None;
            if let Some(vi) = &mut self.vi {
                let terminal = self.session.terminal();
                vi.rehome(&terminal);
                self.view_top = terminal.view_top();
            }
        }
    }

    pub fn leave_vi(&mut self) {
        if self.vi.take().is_some() {
            self.session.terminal().scroll_to_bottom();
        }
    }

    pub fn enter_vi(&mut self) {
        if self.vi.is_none() {
            let terminal = self.session.terminal();
            let mut vi = ViMode::new(&terminal);
            vi.set_register(self.register.clone());
            if let Some(selection) = self.selection.take() {
                vi.start_visual(selection.kind, selection.anchor, selection.head);
                vi.clamp(&terminal);
            }
            self.view_top = terminal.view_top();
            self.vi = Some(vi);
        }
    }

    pub fn queue(&mut self, key: ViKey) {
        self.keys.push_back(key);
    }

    pub fn edited_until(&self) -> Option<Instant> {
        self.edited_until
    }

    pub fn edit_done(&mut self) {
        self.edited_until = None;
    }

    pub fn next_action(&mut self) -> Option<ViAction> {
        if self.edited_until.is_some_and(|at| Instant::now() < at) {
            return None;
        }
        self.edited_until = None;
        let key = self.keys.pop_front()?;
        if self.vi.is_none() {
            self.send(keys::vi_key_bytes(key));
            return Some(ViAction::None);
        }
        let action = self.vi_key(key);
        if let ViAction::Edit { bytes, leave } = &action {
            if *leave {
                self.leave_vi();
            } else {
                let answers = self.session.terminal().reports_line();
                let time = if answers { ANSWER_TIMEOUT } else { REDRAW_TIME };
                self.edited_until = Some(Instant::now() + time);
            }
            self.send(bytes.clone());
            self.view_top = self.session.terminal().view_top();
        }
        Some(action)
    }

    fn vi_key(&mut self, key: ViKey) -> ViAction {
        let Some(vi) = &mut self.vi else {
            return ViAction::None;
        };
        let mut terminal = self.session.terminal();
        terminal.set_view_top(self.view_top);
        let action = vi.key(&mut terminal, key);
        if vi.register() != self.register {
            self.register = vi.register().to_owned();
        }
        self.view_top = terminal.view_top();
        action
    }

    pub fn scroll_by(&mut self, lines: isize) {
        let mut terminal = self.session.terminal();
        terminal.scroll_view(lines);
        self.view_top = terminal.view_top();
        if let Some(vi) = &mut self.vi {
            vi.follow_view(&terminal);
        }
    }

    pub fn send(&mut self, bytes: Vec<u8>) {
        self.selection = None;
        self.session.terminal().scroll_to_bottom();
        self.session.write(bytes);
    }

    pub fn selected(&self) -> Option<Selection> {
        let marked = self.vi.as_ref().and_then(ViMode::selection);
        marked.or(self.selection)
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selected()?;
        Some(selection.text(&self.session.terminal()))
    }

    pub fn start_selection(&mut self, cell: CellAt, clicks: u8) {
        let terminal = self.session.terminal();
        let point = point(&terminal, cell);
        self.vi = None;
        self.selection = match clicks {
            1 => None,
            2 => {
                let (anchor, head) = word_at(&terminal, point);
                Some(Selection {
                    kind: SelectionKind::Char,
                    anchor,
                    head,
                })
            }
            _ => Some(Selection {
                kind: SelectionKind::Line,
                anchor: point,
                head: point,
            }),
        };
    }

    pub fn extend_selection(
        &mut self,
        cell: CellAt,
        (from, clicks): (CellAt, u8),
        outside: isize,
        block: bool,
    ) {
        let mut terminal = self.session.terminal();
        if outside != 0 {
            terminal.scroll_view(outside);
        }
        let head = point(&terminal, cell);
        if let Some(selection) = &mut self.selection {
            if clicks != 2 || head < selection.anchor || head > selection.head {
                selection.head = head;
            }
        } else if cell != from {
            let kind = if block {
                SelectionKind::Block
            } else {
                SelectionKind::Char
            };
            let anchor = point(&terminal, from);
            self.selection = Some(Selection { kind, anchor, head });
        }
    }

    pub fn link_at(&self, cell: CellAt) -> Option<(String, Selection)> {
        let terminal = self.session.terminal();
        let (uri, anchor, head) = zestterm_vt::link_at(&terminal, point(&terminal, cell))?;
        let kind = SelectionKind::Char;
        Some((uri, Selection { kind, anchor, head }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::thread::sleep;

    use zestterm_vt::{CommandLine, Event};

    use super::*;
    use crate::pty::Launch;

    struct Shell {
        pane: Pane,
        home: PathBuf,
        refused: Vec<String>,
    }

    impl Shell {
        fn start(name: &str, program: &[&str], cols: usize, rc: &str) -> Option<Self> {
            if !std::path::Path::new(program[0]).exists() {
                return None;
            }
            let program: Vec<String> = program.iter().map(|part| (*part).to_owned()).collect();
            let name = format!("zestterm-{name}-{}", std::process::id());
            let home = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&home).unwrap();
            let env = "FROM_ZSHENV=yes\nunsetopt global_rcs\n";
            std::fs::write(home.join(".zshenv"), env).unwrap();
            std::fs::write(home.join(".zshrc"), rc).unwrap();
            let size = GridSize {
                cols,
                rows: 12,
                width: 800,
                height: 480,
            };
            let mut launch = Launch::new(&program, Some(home.clone()));
            launch.set("ZDOTDIR", &home);
            launch.set("XDG_RUNTIME_DIR", &home);
            launch.integrate();
            let terminal = Terminal::new(cols, 12, 100);
            let session = Session::local(&launch, terminal, size, Arc::new(|| {})).unwrap();
            let zsh = Self {
                pane: Pane::new(session),
                home,
                refused: Vec::new(),
            };
            Some(zsh)
        }

        fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
            for _ in 0..600 {
                let events = self.pane.session.terminal().take_events();
                for event in events {
                    if let Event::LineEdited(edited) = event {
                        assert!(edited, "zsh refused the edit");
                        self.pane.edit_done();
                    }
                }
                while let Some(action) = self.pane.next_action() {
                    match action {
                        ViAction::Exit => self.pane.leave_vi(),
                        ViAction::Refused(reason) => self.refused.push(reason),
                        _ => {}
                    }
                }
                let busy = self
                    .pane
                    .edited_until()
                    .is_some_and(|at| Instant::now() < at);
                if !busy && done(self) {
                    return;
                }
                sleep(Duration::from_millis(5));
            }
            panic!("no {what} in:\n{}", self.screen());
        }

        fn screen(&self) -> String {
            let terminal = self.pane.session.terminal();
            let rows: Vec<String> = (0..12).map(|row| terminal.row_text(row)).collect();
            rows.join("\n")
        }

        fn shows(&mut self, text: &str) {
            self.wait(text, |zsh| zsh.screen().replace('\n', "").contains(text));
        }

        fn keys(&mut self, keys: &str) {
            for c in keys.chars() {
                self.pane.queue(match c {
                    '\n' => ViKey::Enter,
                    c => ViKey::Char(c),
                });
            }
        }

        fn line(&self) -> Option<String> {
            let line = CommandLine::of(&self.pane.session.terminal())?;
            let end = line.text.points.len() - 1;
            line.reported.then(|| line.text.string(0, end))
        }

        fn edit(&mut self, line: &str, keys: &str, expected: &str) {
            if self.line().is_none_or(|line| !line.is_empty()) {
                self.pane.send(vec![0x03]);
            }
            self.wait("empty line", |zsh| zsh.line().is_some_and(|l| l.is_empty()));
            self.pane.send(line.as_bytes().to_vec());
            self.wait(line, |zsh| zsh.line().is_some_and(|l| l == line));
            self.pane.enter_vi();
            self.keys(keys);
            self.wait("keys", |zsh| zsh.pane.keys.is_empty());
            self.pane.leave_vi();
            self.wait(expected, |zsh| zsh.line().is_some_and(|l| l == expected));
            assert_eq!(self.refused, Vec::<String>::new());
        }
    }

    impl Drop for Shell {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    fn edits(zsh: &mut Shell) {
        zsh.shows("b\" $");
        zsh.edit("echo one two", "ciwthree", "echo one three");
        zsh.edit("echo \"one two\" x", "0fnci\"new", "echo \"new\" x");
        zsh.edit("cp old/a old/b", ":s/old/new\n", "cp new/a old/b");
        zsh.edit("cp old/a old/b", ":s/old/new/g\n", "cp new/a new/b");
        zsh.edit("echo a b c d e f g h", "0wxxxxxx", "echo d e f g h");
        zsh.edit("echo a b c d e f", "0wdwdwdwuu", "echo b c d e f");
        zsh.edit("echo a b", "0wxxciwnew", "echo new");
        zsh.edit("echo 日本 é two", "0wwcwx", "echo 日本 x two");
        zsh.edit("echo $(a (b) c)", "0f(ci(new", "echo $(new)");
        zsh.edit("echo a", "hhiX", "echXo a");
        zsh.edit("echo a", "ddiX", "X");
        zsh.edit("echo a;b", "yiw0wP", "echo ba;b");
        zsh.edit("echo a a a", "0:s/a/&\\n/g\n", "echo &\\n &\\n &\\n");
        let long = "echo ".to_owned() + &"abcdefg ".repeat(20);
        let expected = long.replacen("abcdefg abcdefg ", "abcdefg X ", 1);
        zsh.edit(&long, "0wwcwX", &expected);
        zsh.edit(&long, "D", long.trim_end());
        zsh.edit(
            &long,
            ":s/abcdefg /z/g\n",
            &format!("echo {}", "z".repeat(20)),
        );
    }

    #[test]
    fn vi_mode_edits_the_command_line_of_zsh() {
        let rc = "PROMPT='a \"b\" $ '\n[[ $FROM_ZSHENV == yes ]] || PROMPT=bad\n";
        for (cols, keymap) in [(80, "-e"), (23, "-e"), (80, "-v")] {
            let rc = format!("{rc}bindkey {keymap}\n");
            let name = format!("{cols}{keymap}");
            let Some(mut zsh) = Shell::start(&name, &["/usr/bin/zsh"], cols, &rc) else {
                return;
            };
            edits(&mut zsh);
        }
    }

    #[test]
    fn wrapped_zsh_hooks_run_once() {
        let rc = r#"
            PROMPT='a "b" $ '
            autoload -Uz add-zle-hook-widget
            for hook in line-init line-pre-redraw line-finish; do
                eval "count-$hook() { (( ++calls[$hook] )) }"
                eval "wrap-$hook() { zle saved-$hook -- \"\$@\" }"
                zle -N count-$hook
                add-zle-hook-widget $hook count-$hook
                zle -A zle-$hook saved-$hook
                zle -N zle-$hook wrap-$hook
            done
            typeset -A calls
        "#;
        let Some(mut zsh) = Shell::start("wrapped", &["/usr/bin/zsh"], 80, rc) else {
            return;
        };
        zsh.shows("b\" $");
        zsh.edit("echo one two", "ciwthree", "echo one three");
        zsh.pane.send(vec![0x15]);
        zsh.pane.send(b"echo \"<$calls[line-finish]>\"\r".to_vec());
        zsh.shows("<1>");
        assert!(!zsh.screen().contains("nested"), "{}", zsh.screen());
    }

    #[test]
    fn vi_mode_edits_the_command_line_of_bash() {
        let program = ["/usr/bin/bash", "--norc", "--noprofile"];
        let Some(mut bash) = Shell::start("bash", &program, 80, "") else {
            return;
        };
        bash.wait("prompt", |bash| {
            let terminal = bash.pane.session.terminal();
            terminal.modes().bracketed_paste
        });
        for (line, keys, expected) in [
            ("echo one two", "bbciwnew", "$ echo new two"),
            ("echo one two", "bbbxx", "$ ho one two"),
            ("echo (a b) c", "bbci(x", "$ echo (x) c"),
            ("echo one two", "ccnew", "$ new"),
        ] {
            bash.pane.send(vec![0x05, 0x15]);
            bash.pane.send(line.as_bytes().to_vec());
            bash.wait(line, |bash| bash.screen().trim_end().ends_with(line));
            bash.pane.enter_vi();
            bash.keys(keys);
            bash.wait(expected, |bash| {
                bash.pane.keys.is_empty() && bash.screen().trim_end().ends_with(expected)
            });
            bash.pane.leave_vi();
        }
        bash.pane.enter_vi();
        bash.keys(":s/new/x\n");
        bash.wait("refusal", |bash| bash.refused.len() == 1);
    }
}
