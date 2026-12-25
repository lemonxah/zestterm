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
        "hjklwbeWBEG0^$gzyviVoftFT;,%{}HML/?nN*#123\n\x1b\x04\x15\x02\x06\x05\x19\x16ab"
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
