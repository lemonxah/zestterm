use zestterm_vt::{Terminal, ViAction, ViKey, ViMode};

fn open(cols: usize, rows: usize, text: &str) -> (Terminal, ViMode) {
    let mut term = Terminal::new(cols, rows, 1000);
    term.feed(text.replace('\n', "\r\n").as_bytes());
    let vi = ViMode::new(&term);
    (term, vi)
}

fn press(term: &mut Terminal, vi: &mut ViMode, keys: &str) -> ViAction {
    let mut last = ViAction::None;
    for c in keys.chars() {
        let key = match c {
            '\n' => ViKey::Enter,
            '\x1b' => ViKey::Escape,
            '\x01'..='\x1a' => ViKey::Ctrl(char::from(c as u8 + 0x60)),
            c => ViKey::Char(c),
        };
        last = vi.key(term, key);
    }
    last
}

fn at(vi: &ViMode) -> (usize, usize) {
    (vi.cursor().line, vi.cursor().col)
}

fn yank(text: &str, keys: &str) -> String {
    let (mut term, mut vi) = open(20, 5, text);
    match press(&mut term, &mut vi, keys) {
        ViAction::Yank(text) => text,
        other => panic!("expected a yank, got {other:?}"),
    }
}

#[test]
fn word_motions_match_vim() {
    let (mut t, mut v) = open(40, 5, "foo.bar  baz_1 qux\n\n  end");
    press(&mut t, &mut v, "gg0");
    let mut stops = Vec::new();
    for _ in 0..7 {
        press(&mut t, &mut v, "w");
        stops.push(at(&v));
    }
    assert_eq!(
        stops,
        [(0, 3), (0, 4), (0, 9), (0, 15), (1, 0), (2, 2), (2, 4)]
    );
    press(&mut t, &mut v, "gg0e");
    assert_eq!(at(&v), (0, 2));
    press(&mut t, &mut v, "eee");
    assert_eq!(at(&v), (0, 13));
    press(&mut t, &mut v, "bb");
    assert_eq!(at(&v), (0, 4));
    press(&mut t, &mut v, "0W");
    assert_eq!(at(&v), (0, 9));
    press(&mut t, &mut v, "ge");
    assert_eq!(at(&v), (0, 6));
    press(&mut t, &mut v, "03w");
    assert_eq!(at(&v), (0, 9));
}

#[test]
fn line_and_column_motions() {
    let (mut t, mut v) = open(20, 5, "  abc def\nxy\nlonger line");
    press(&mut t, &mut v, "gg$");
    assert_eq!(at(&v), (0, 8));
    press(&mut t, &mut v, "j");
    assert_eq!(at(&v), (1, 1));
    press(&mut t, &mut v, "j");
    assert_eq!(at(&v), (2, 10));
    press(&mut t, &mut v, "gg^");
    assert_eq!(at(&v), (0, 2));
    press(&mut t, &mut v, "fd");
    assert_eq!(at(&v), (0, 6));
    press(&mut t, &mut v, "0te");
    assert_eq!(at(&v), (0, 6));
    press(&mut t, &mut v, "G0fn;");
    assert_eq!(at(&v), (2, 9));
    press(&mut t, &mut v, ",");
    assert_eq!(at(&v), (2, 2));
    press(&mut t, &mut v, "2G");
    assert_eq!(at(&v).0, 1);
}

#[test]
fn moves_through_the_whole_scrollback() {
    let text: Vec<String> = (0..200).map(|i| format!("line {i}")).collect();
    let (mut t, mut v) = open(20, 10, &text.join("\n"));
    press(&mut t, &mut v, "gg");
    assert_eq!(t.row_text(0), "line 0");
    assert_eq!(t.view_top(), 0);
    press(&mut t, &mut v, "\x04");
    assert_eq!((at(&v).0, t.view_top()), (5, 5));
    press(&mut t, &mut v, "G");
    assert_eq!(at(&v).0, 199);
    assert_eq!(t.scroll_offset(), 0);
    press(&mut t, &mut v, "100Gzt");
    assert_eq!(t.row_text(0), "line 99");
}

#[test]
fn yanks_characters_lines_and_blocks() {
    let text = "one two\nthree four\nfive six";
    assert_eq!(yank(text, "gg0vey"), "one");
    assert_eq!(yank(text, "gg0wvjy"), "two\nthree");
    assert_eq!(yank(text, "ggVjy"), "one two\nthree four\n");
    assert_eq!(yank(text, "gg2yy"), "one two\nthree four\n");
    assert_eq!(yank(text, "gg0l\x16jly"), "ne\nhr");
    assert_eq!(yank(text, "gg0wviwy"), "two");
    assert_eq!(yank(text, "gg0wyiw"), "two");
    assert_eq!(yank(text, "gg0wvbohy"), "one ");
}

#[test]
fn wrapped_lines_are_copied_as_one() {
    let long = "abcdefghijklmnopqrstuvwxyz";
    assert_eq!(yank(long, "ggVy"), format!("{long}\n"));
    assert_eq!(yank(long, "gg0vey"), long);
}

#[test]
fn search_covers_scrollback_and_wraps_around() {
    let mut text: Vec<String> = (0..100).map(|i| format!("row {i}")).collect();
    text[10] = "Needle one".into();
    text[50] = "a needle two".into();
    let (mut t, mut v) = open(20, 10, &text.join("\n"));
    press(&mut t, &mut v, "?needle\n");
    assert_eq!(at(&v), (50, 2));
    assert_eq!(v.match_position(), Some((2, 2)));
    press(&mut t, &mut v, "n");
    assert_eq!(at(&v), (10, 0));
    press(&mut t, &mut v, "n");
    assert_eq!(at(&v), (50, 2));
    press(&mut t, &mut v, "N");
    assert_eq!(at(&v), (10, 0));
    press(&mut t, &mut v, "/Needle\n");
    assert_eq!(v.match_position(), Some((1, 1)));
    press(&mut t, &mut v, "/nothing here\n");
    assert_eq!(v.match_position(), Some((0, 0)));
    assert_eq!(at(&v), (10, 0));
}

#[test]
fn search_finds_text_across_a_wrap() {
    let (mut t, mut v) = open(10, 5, "xxxxxxxxneedle\nend");
    press(&mut t, &mut v, "?needle\n");
    assert_eq!(at(&v), (0, 8));
    assert_eq!(v.visible_matches(&t).len(), 1);
}

#[test]
fn cancelling_a_search_returns_to_the_start() {
    let (mut t, mut v) = open(20, 5, "alpha\nbeta\ngamma");
    let before = at(&v);
    press(&mut t, &mut v, "/alp");
    assert_eq!(at(&v), (0, 0));
    assert_eq!(v.prompt(), Some(('/', "alp")));
    press(&mut t, &mut v, "\x1b");
    assert_eq!(at(&v), before);
}

#[test]
fn escape_leaves_visual_before_leaving_the_mode() {
    let (mut t, mut v) = open(20, 5, "alpha");
    assert_eq!(press(&mut t, &mut v, "v\x1b"), ViAction::None);
    assert_eq!(v.label(), "NORMAL");
    assert_eq!(press(&mut t, &mut v, "\x1b"), ViAction::Exit);
}

#[test]
fn brackets_paragraphs_and_wide_characters() {
    let (mut t, mut v) = open(20, 8, "f(a[1], b)\n\n日本 x\n\nend");
    press(&mut t, &mut v, "gg0%");
    assert_eq!(at(&v), (0, 9));
    press(&mut t, &mut v, "%");
    assert_eq!(at(&v), (0, 1));
    press(&mut t, &mut v, "}");
    assert_eq!(at(&v), (1, 0));
    press(&mut t, &mut v, "jl");
    assert_eq!(at(&v), (2, 2));
    press(&mut t, &mut v, "h");
    assert_eq!(at(&v), (2, 0));
}

#[test]
fn positions_survive_scrollback_eviction() {
    let mut term = Terminal::new(20, 3, 5);
    for i in 0..20 {
        term.feed(format!("n{i}\r\n").as_bytes());
    }
    let mut vi = ViMode::new(&term);
    press(&mut term, &mut vi, "gg0vey");
    let line = vi.cursor().line;
    assert_eq!(line, term.first_line());
    term.feed(b"more\r\nmore\r\nmore\r\n");
    press(&mut term, &mut vi, "l");
    assert!(vi.cursor().line >= term.first_line());
}

#[test]
fn random_keys_never_leave_the_buffer() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let keys: Vec<char> =
        "hjklwbeWBEG0^$gzyviVoftFT;,%{}HMLcdxXsSDCpPur~I:(\"/?nN*#123\n\x1b\x04\x15\x02\x06\x05\x19\x16ab"
            .chars()
            .collect();
    let mut term = Terminal::new(15, 6, 40);
    let mut vi = ViMode::new(&term);
    for _ in 0..60_000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        match seed % 12 {
            0 => term.feed("ab (日) x\r\n\r\n".as_bytes()),
            1 if seed % 96 == 1 => {
                term.resize((seed >> 8) as usize % 30 + 1, (seed >> 16) as usize % 9 + 1)
            }
            _ => {
                let key = keys[(seed >> 8) as usize % keys.len()];
                press(&mut term, &mut vi, &key.to_string());
                let cursor = vi.cursor();
                assert!((term.first_line()..=term.last_line()).contains(&cursor.line));
                assert!(cursor.col < term.cols());
                if let Some(selection) = vi.selection() {
                    selection.text(&term);
                }
                vi.visible_matches(&term);
            }
        }
    }
}

const PROMPT: &str = "it's \"me\" ❯ ";

struct Shell {
    term: Terminal,
    vi: ViMode,
    line: Vec<char>,
    cursor: usize,
    before: Vec<Vec<char>>,
    left: bool,
}

impl Shell {
    fn new(cols: usize, line: &str, cursor: usize) -> Self {
        let term = Terminal::new(cols, 8, 100);
        let vi = ViMode::new(&term);
        let mut shell = Self {
            term,
            vi,
            line: line.chars().collect(),
            cursor,
            before: Vec::new(),
            left: false,
        };
        shell.term.feed(b"some \"old output\" here\r\n");
        shell.draw();
        shell.vi = ViMode::new(&shell.term);
        shell
    }

    fn draw(&mut self) {
        let text = |chars: &[char]| chars.iter().collect::<String>().replace('\n', "\r\n");
        let (left, right) = self.line.split_at(self.cursor);
        self.term.feed(b"\x1b[2;1H\x1b[J");
        self.term.feed((PROMPT.to_owned() + &text(left)).as_bytes());
        self.term.feed(b"\x1b7");
        self.term.feed(text(right).as_bytes());
        self.term.feed("\x1b[90m suggested\x1b[m\x1b8".as_bytes());
        let report = format!("\x1b]7877;line;{};{}\x07", self.cursor, self.line.len());
        self.term.feed(report.as_bytes());
    }

    fn run(&mut self, bytes: &[u8]) {
        let text = std::str::from_utf8(bytes).unwrap();
        let edit = text
            .strip_prefix("\x1b[7877~")
            .and_then(|text| text.strip_suffix("\x1b[201~"))
            .unwrap()
            .replace('\r', "\n");
        if edit == "undo" {
            self.line = self.before.pop().unwrap();
        } else {
            let mut fields = edit.splitn(4, ';');
            let mut number = || fields.next().unwrap().parse::<usize>().unwrap();
            let (start, end, cursor) = (number(), number(), number());
            let rest: Vec<char> = fields.next().unwrap().chars().collect();
            let (old, new) = rest.split_at(end - start);
            assert_eq!(&self.line[start..end], old);
            self.before.push(self.line.clone());
            self.line.splice(start..end, new.iter().copied());
            assert!(cursor <= self.line.len());
            self.cursor = cursor;
        }
        self.cursor = self.cursor.min(self.line.len());
        self.draw();
    }

    fn press(&mut self, keys: &str) -> &mut Self {
        for c in keys.chars() {
            if self.left {
                self.line.insert(self.cursor, c);
                self.cursor += 1;
                continue;
            }
            match press(&mut self.term, &mut self.vi, &c.to_string()) {
                ViAction::Edit { bytes, leave } => {
                    self.run(&bytes);
                    self.left = leave;
                }
                ViAction::Refused(reason) => panic!("{keys}: {reason}"),
                ViAction::Exit => self.left = true,
                ViAction::None | ViAction::Yank(_) => {}
            }
        }
        self
    }

    fn text(&self) -> String {
        self.line.iter().collect()
    }
}

fn edit(line: &str, keys: &str) -> String {
    let narrow = Shell::new(17, line, line.chars().count())
        .press(keys)
        .text();
    let wide = Shell::new(200, line, 0).press(keys).text();
    assert_eq!(narrow, wide, "{line} {keys}");
    wide
}

#[test]
fn changes_text_objects_on_the_command_line() {
    let line = "echo \"hello big world\" 'a b' $(run (x) y)";
    let start = "0:s/echo/echo/\n";
    let after = |keys: &str| edit(line, &format!("{start}{keys}"));
    assert_eq!(
        after("wwciwNEW"),
        "echo \"NEW big world\" 'a b' $(run (x) y)"
    );
    assert_eq!(after("fbci\"NEW"), "echo \"NEW\" 'a b' $(run (x) y)");
    assert_eq!(after("ci\"NEW"), "echo \"NEW\" 'a b' $(run (x) y)");
    assert_eq!(after("fbca\"NEW "), "echo NEW 'a b' $(run (x) y)");
    assert_eq!(after("ci'"), "echo \"hello big world\" '' $(run (x) y)");
    assert_eq!(after("di("), "echo \"hello big world\" 'a b' $()");
    assert_eq!(
        after("fxci(z"),
        "echo \"hello big world\" 'a b' $(run (z) y)"
    );
    assert_eq!(after("fxc2ibz"), "echo \"hello big world\" 'a b' $(z)");
    assert_eq!(after("fxda)"), "echo \"hello big world\" 'a b' $(run  y)");
    assert_eq!(after("fbdaw"), "echo \"hello world\" 'a b' $(run (x) y)");
    assert_eq!(after("fbvi\"cQ"), "echo \"Q\" 'a b' $(run (x) y)");
    assert_eq!(edit("a \"x\\\"y\" b", "0:s/a/a/\nci\"n"), "a \"n\" b");
    assert_eq!(edit("a \"\" b", ":s/a/a/\nci\"n"), "a \"n\" b");
    assert_eq!(edit("a {b [c] d}", ":s/c/c/\ndi["), "a {b [] d}");
    assert_eq!(edit("a {b [c] d}", ":s/c/c/\ndi{"), "a {}");
}

#[test]
fn operators_take_motions_and_counts() {
    let after = |keys: &str| edit("one two.three four", &format!(":s/one/one/\n{keys}"));
    assert_eq!(after("dw"), "two.three four");
    assert_eq!(after("cwNEW"), "NEW two.three four");
    assert_eq!(after("d2w"), ".three four");
    assert_eq!(after("wdW"), "one four");
    assert_eq!(after("2dW"), "four");
    assert_eq!(after("de"), " two.three four");
    assert_eq!(after("d$"), "");
    assert_eq!(after("wD"), "one ");
    assert_eq!(after("wCx"), "one x");
    assert_eq!(after("dt."), ".three four");
    assert_eq!(after("df."), "three four");
    assert_eq!(after("wdb"), "two.three four");
    assert_eq!(after("wd0"), "two.three four");
    assert_eq!(after("wdFn"), "otwo.three four");
    assert_eq!(after("wdiw"), "one .three four");
    assert_eq!(after("fxdtxdfx"), "one two.three four");
    assert_eq!(after("Wdwdw"), "one three four");
    assert_eq!(after("Whdw"), "onetwo.three four");
    assert_eq!(after("WWdw"), "one two.three ");
    assert_eq!(after("wxx"), "one o.three four");
    assert_eq!(after("w2xX"), "oneo.three four");
    assert_eq!(after("w3xu"), "one two.three four");
    assert_eq!(after("wrX"), "one Xwo.three four");
    assert_eq!(after("w3rX"), "one XXX.three four");
    assert_eq!(after("w3~"), "one TWO.three four");
    assert_eq!(after("wsX"), "one Xwo.three four");
    assert_eq!(after("wccnew"), "new");
    assert_eq!(after("wSnew"), "new");
    assert_eq!(after("wdd"), "");
    assert_eq!(after("wved"), "one .three four");
    assert_eq!(after("dwwP"), "twoone .three four");
    assert_eq!(after("yiwwviwp"), "one one.three four");
    assert_eq!(after("d\x1bx"), "ne two.three four");
    assert_eq!(after("W0x"), "ne two.three four");
    assert_eq!(after("W^x"), "ne two.three four");
}

#[test]
fn inserting_moves_the_shell_cursor() {
    let after = |keys: &str| edit("one two", &format!(":s/two/two/\n{keys}"));
    assert_eq!(after("iX"), "one Xtwo");
    assert_eq!(after("aX"), "one tXwo");
    assert_eq!(after("AX"), "one twoX");
    assert_eq!(after("IX"), "Xone two");
    assert_eq!(Shell::new(80, "one", 3).press("iX").text(), "oneX");
    assert_eq!(Shell::new(80, "one", 3).press("aX").text(), "oneX");
    assert_eq!(Shell::new(80, "one", 3).press("hiX").text(), "oXne");
    assert_eq!(Shell::new(80, "one", 3).press("$x").text(), "on");
    assert_eq!(Shell::new(80, "one", 3).press("ciwX").text(), "X");
    assert_eq!(Shell::new(80, "one ", 4).press("x").text(), "one");
    assert_eq!(Shell::new(80, "", 0).press("iX").text(), "X");
    assert_eq!(Shell::new(80, "", 0).press("ccX").text(), "X");
}

#[test]
fn substitutes_on_the_command_line() {
    let line = "cp /old/a.txt /old/b.txt";
    assert_eq!(edit(line, ":s/old/new\n"), "cp /new/a.txt /old/b.txt");
    assert_eq!(edit(line, ":s/old/new/g\n"), "cp /new/a.txt /new/b.txt");
    assert_eq!(edit(line, ":%s#/old#/x/y#g\n"), "cp /x/y/a.txt /x/y/b.txt");
    assert_eq!(edit(line, ":s/\\/old\\//\\/\n"), "cp /a.txt /old/b.txt");
    assert_eq!(edit(line, ":s/OLD/n/i\n"), "cp /n/a.txt /old/b.txt");
    assert_eq!(edit(line, ":s/.txt//g\n"), "cp /old/a /old/b");
    assert_eq!(edit(line, ":s/old/new/g\nu"), line);
    assert_eq!(edit(line, ":s/old\x1b"), line);
    assert_eq!(edit("日本 日本", ":s/本/x/g\n"), "日x 日x");
    assert_eq!(edit("a\nb a", ":s/a/c/g\n"), "c\nb c");
    let mut shell = Shell::new(80, line, 0);
    let mut asked = |keys: &str| press(&mut shell.term, &mut shell.vi, keys);
    assert!(matches!(asked(":s/zzz/x\n"), ViAction::Refused(_)));
    assert!(matches!(asked(":s/suggested/x\n"), ViAction::Refused(_)));
    assert!(matches!(asked(":s/me/x\n"), ViAction::Refused(_)));
    assert!(matches!(asked(":w\n"), ViAction::Refused(_)));
    assert_eq!(asked(":q\n"), ViAction::Exit);
}

#[test]
fn only_the_command_line_can_be_edited() {
    let mut shell = Shell::new(80, "echo hi", 7);
    let mut asked = |keys: &str| press(&mut shell.term, &mut shell.vi, keys);
    for keys in [
        "ggdw", "ggdd", "ggx", "ggvd", "ggciw", "gg0rx", "G0x", "G0ciw",
    ] {
        assert!(matches!(asked(keys), ViAction::Refused(_)), "{keys}");
    }
    assert_eq!(asked("gg0yi\""), ViAction::Yank("old output".into()));
    assert_eq!(asked("gg0yw"), ViAction::Yank("some ".into()));
    assert_eq!(
        asked("gg0y$"),
        ViAction::Yank("some \"old output\" here".into())
    );
    shell.term.feed(b"\x1b]7877;end\x07");
    let action = press(&mut shell.term, &mut shell.vi, "Gdd");
    assert!(matches!(action, ViAction::Refused(_)));
}

#[test]
fn other_shells_get_key_presses() {
    let (mut t, mut v) = open(40, 5, "\x1b[?2004h$ echo one two");
    let mut asked = |keys: &str| match press(&mut t, &mut v, keys) {
        ViAction::Edit { bytes, .. } => String::from_utf8(bytes).unwrap(),
        other => format!("{other:?}"),
    };
    assert_eq!(asked("bbciw"), "\x1b[D\x1b[D\x1b[D\x1b[D\x7f\x7f\x7f");
    assert_eq!(asked("x"), "\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x7f");
    assert_eq!(asked("dd"), "\x05\x15");
    assert_eq!(asked("A"), "Exit");
    assert_eq!(asked("I"), "\x01");
    assert_eq!(asked("u"), "\x1f");
    assert_eq!(asked("$rx"), "\x7f\x1b[200~x\x1b[201~\x1b[D");
    assert!(asked(":s/one/x\n").starts_with("Refused"));
}
