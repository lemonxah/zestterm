use zestterm_vt::{Color, CursorShape, Flags, MouseMode, Terminal};

fn term(cols: usize, rows: usize, input: &str) -> Terminal {
    let mut term = Terminal::new(cols, rows, 100);
    term.feed(input.as_bytes());
    term
}

fn screen(term: &Terminal) -> Vec<String> {
    (0..term.rows()).map(|r| term.row_text(r)).collect()
}

#[test]
fn prints_and_moves_to_new_lines() {
    let t = term(10, 3, "one\r\ntwo");
    assert_eq!(screen(&t), ["one", "two", ""]);
    assert_eq!(t.cursor_position(), (3, 1));
}

#[test]
fn wraps_only_when_the_next_character_arrives() {
    let mut t = term(5, 3, "abcde");
    assert_eq!(t.cursor_position(), (4, 0));
    t.feed(b"f");
    assert_eq!(screen(&t), ["abcde", "f", ""]);
}

#[test]
fn autowrap_can_be_disabled() {
    let t = term(5, 2, "\x1b[?7labcdefg");
    assert_eq!(screen(&t)[0], "abcdg");
    assert_eq!(screen(&t)[1], "");
}

#[test]
fn split_input_matches_whole_input() {
    let input = "a\x1b[31mb日\x1b[1;5Hc\x1b]2;title\x1b\\é\x1b[38;2;1;2;3mx👍";
    let whole = term(20, 4, input);
    let mut split = Terminal::new(20, 4, 100);
    for byte in input.as_bytes() {
        split.feed(&[*byte]);
    }
    assert_eq!(screen(&whole), screen(&split));
    assert_eq!(whole.title(), "title");
    assert_eq!(split.title(), "title");
    let a: Vec<_> = whole.visible_rows().cloned().collect();
    let b: Vec<_> = split.visible_rows().cloned().collect();
    assert_eq!(a, b);
}

#[test]
fn invalid_utf8_becomes_replacement_characters() {
    let mut t = Terminal::new(10, 1, 0);
    t.feed(b"a\xffb\xe6\x97c");
    assert_eq!(t.row_text(0), "a\u{fffd}b\u{fffd}c");
}

#[test]
fn colours_in_every_notation() {
    let t = term(
        10,
        1,
        "\x1b[31ma\x1b[38;5;200mb\x1b[38;2;1;2;3mc\x1b[38:2::4:5:6md\x1b[38:2:7:8:9me\x1b[97mf\x1b[mg",
    );
    let row = t.visible_rows().next().unwrap();
    let colors: Vec<_> = row.cells[..7].iter().map(|c| c.fg).collect();
    assert_eq!(
        colors,
        [
            Color::Indexed(1),
            Color::Indexed(200),
            Color::Rgb(1, 2, 3),
            Color::Rgb(4, 5, 6),
            Color::Rgb(7, 8, 9),
            Color::Indexed(15),
            Color::Default,
        ]
    );
}

#[test]
fn colour_arguments_do_not_leak_into_attributes() {
    let t = term(5, 1, "\x1b[38;5;1;4ma\x1b[4:0mb\x1b[4:3mc");
    let row = t.visible_rows().next().unwrap();
    assert!(row.cells[0].flags.contains(Flags::UNDERLINE));
    assert!(!row.cells[0].flags.contains(Flags::BOLD));
    assert!(!row.cells[1].flags.contains(Flags::UNDERLINE));
    assert!(row.cells[2].flags.contains(Flags::UNDERLINE));
}

#[test]
fn scrolling_region_leaves_other_rows_alone() {
    let t = term(5, 4, "a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\n");
    assert_eq!(screen(&t), ["a", "c", "", "d"]);
    assert_eq!(t.history_len(), 0);
}

#[test]
fn insert_and_delete_lines() {
    let t = term(5, 4, "a\r\nb\r\nc\r\nd\x1b[2;1H\x1b[L");
    assert_eq!(screen(&t), ["a", "", "b", "c"]);
    let t = term(5, 4, "a\r\nb\r\nc\r\nd\x1b[1;1H\x1b[2M");
    assert_eq!(screen(&t), ["c", "d", "", ""]);
    assert_eq!(t.history_len(), 0);
}

#[test]
fn insert_delete_and_erase_characters() {
    assert_eq!(term(6, 1, "abcdef\x1b[2G\x1b[2@").row_text(0), "a  bcd");
    assert_eq!(term(6, 1, "abcdef\x1b[2G\x1b[2P").row_text(0), "adef");
    assert_eq!(term(6, 1, "abcdef\x1b[2G\x1b[2X").row_text(0), "a  def");
    assert_eq!(term(6, 1, "abcdef\x1b[3G\x1b[1K").row_text(0), "   def");
}

#[test]
fn wide_characters_take_two_cells_and_are_never_split() {
    let t = term(6, 1, "日本");
    assert_eq!(t.cursor_position(), (4, 0));
    assert_eq!(term(6, 1, "日本\x1b[2Gx").row_text(0), " x本");
    assert_eq!(term(6, 1, "日本\x1b[1Gx").row_text(0), "x 本");
    let t = term(3, 2, "ab日");
    assert_eq!(screen(&t), ["ab", "日"]);
}

#[test]
fn combining_marks_join_the_previous_cell() {
    let t = term(6, 1, "e\u{301}x");
    assert_eq!(t.row_text(0), "e\u{301}x");
    assert_eq!(t.cursor_position(), (2, 0));
}

#[test]
fn alternate_screen_restores_the_main_screen_and_cursor() {
    let mut t = term(10, 3, "main\x1b[?1049h\x1b[Halt");
    assert!(t.on_alternate_screen());
    assert_eq!(t.row_text(0), "alt");
    t.feed(b"\x1b[?1049l");
    assert_eq!(t.row_text(0), "main");
    assert_eq!(t.cursor_position(), (4, 0));
}

#[test]
fn scrollback_keeps_its_place_while_output_arrives() {
    let mut t = term(5, 2, "1\r\n2\r\n3\r\n4");
    assert_eq!(t.history_len(), 2);
    t.scroll_view(1);
    assert_eq!(screen(&t), ["2", "3"]);
    t.feed(b"\r\n5");
    assert_eq!(screen(&t), ["2", "3"]);
    t.scroll_to_bottom();
    assert_eq!(screen(&t), ["4", "5"]);
}

#[test]
fn scrollback_is_limited() {
    let mut t = Terminal::new(5, 2, 3);
    for i in 0..20 {
        t.feed(format!("{i}\r\n").as_bytes());
    }
    assert_eq!(t.history_len(), 3);
}

#[test]
fn resizing_rewraps_long_lines_and_back() {
    let mut t = term(10, 4, "abcdefghijkl\r\n$ ");
    assert_eq!(screen(&t), ["abcdefghij", "kl", "$", ""]);
    t.resize(5, 4);
    assert_eq!(screen(&t), ["abcde", "fghij", "kl", "$"]);
    assert_eq!(t.cursor_position(), (2, 3));
    t.resize(10, 4);
    assert_eq!(screen(&t), ["abcdefghij", "kl", "$", ""]);
    assert_eq!(t.cursor_position(), (2, 2));
}

#[test]
fn rewrapping_keeps_spaces_and_wide_characters() {
    let mut t = term(4, 4, "abc def");
    t.resize(8, 4);
    assert_eq!(t.row_text(0), "abc def");
    let mut t = term(4, 4, "abc日x");
    assert_eq!(screen(&t)[..2], ["abc", "日x"]);
    t.resize(8, 4);
    assert_eq!(t.row_text(0), "abc日x");
}

#[test]
fn resizing_after_clear_does_not_bring_history_back() {
    let mut t = term(10, 3, "1\r\n2\r\n3\r\n4\r\n5\x1b[H\x1b[2J$ ");
    t.resize(9, 3);
    assert_eq!(screen(&t), ["$", "", ""]);
    t.resize(9, 2);
    assert_eq!(screen(&t), ["$", ""]);
}

#[test]
fn growing_reveals_history() {
    let mut t = term(5, 2, "1\r\n2\r\n3\r\n4");
    t.resize(5, 4);
    assert_eq!(screen(&t), ["1", "2", "3", "4"]);
    assert_eq!(t.cursor_position(), (1, 3));
}

#[test]
fn answers_queries() {
    let mut t = term(
        80,
        24,
        "\x1b[3;4H\x1b[6n\x1b[5n\x1b[c\x1b[?2026$p\x1b[?9999$p\x1b[18t",
    );
    let replies = String::from_utf8(t.take_replies()).unwrap();
    assert_eq!(
        replies,
        "\x1b[3;4R\x1b[0n\x1b[?62;22c\x1b[?2026;2$y\x1b[?9999;0$y\x1b[8;24;80t"
    );
    assert!(t.take_replies().is_empty());
}

#[test]
fn tracks_modes_and_cursor_shape() {
    let t = term(5, 2, "\x1b[?1;1002;1006;2004h\x1b[6 q\x1b[?25l");
    let modes = t.modes();
    assert!(modes.app_cursor && modes.mouse_sgr && modes.bracketed_paste);
    assert_eq!(modes.mouse, MouseMode::Drag);
    assert!(t.cursor().is_none());
    let t = term(5, 2, "\x1b[6 q");
    assert_eq!(t.cursor().unwrap().shape, CursorShape::Bar);
}

#[test]
fn tabs_line_drawing_and_repeat() {
    assert_eq!(term(20, 1, "a\tb").row_text(0), "a       b");
    assert_eq!(term(20, 1, "\x1b(0qx\x1b(Bq").row_text(0), "─│q");
    assert_eq!(term(20, 1, "ab\x1b[3b").row_text(0), "abbbb");
}

#[test]
fn string_sequences_never_reach_the_screen() {
    let t = term(
        20,
        1,
        "a\x1b_Gf=100;AAAA\x1b\\b\x1bPq#0\x1b\\c\x1b^x\x1b\\d",
    );
    assert_eq!(t.row_text(0), "abcd");
}

#[test]
fn survives_random_input_and_resizes() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let pieces: [&[u8]; 14] = [
        b"\x1b[",
        b"\x1b]",
        b"\x1b_",
        b"\x1b\\",
        b"\x1b",
        b";",
        b"?",
        b"\r\n",
        b"h",
        b"r",
        b"99999",
        "日👍e\u{301}".as_bytes(),
        b"\x1b[?1049h",
        b"\x1b[?1049l",
    ];
    let mut t = Terminal::new(20, 6, 50);
    for _ in 0..200_000 {
        let value = next();
        match value % 8 {
            0..=3 => t.feed(pieces[(value >> 8) as usize % pieces.len()]),
            4 if value % 64 == 4 => {
                t.resize((value >> 8) as usize % 30, (value >> 16) as usize % 12);
            }
            5 => t.scroll_view((value >> 8) as isize % 7 - 3),
            _ => t.feed(&[(value >> 8) as u8]),
        }
        assert!(t.visible_rows().all(|r| r.cells.len() == t.cols()));
        assert_eq!(t.visible_rows().count(), t.rows());
        let (col, row) = t.cursor_position();
        assert!(col < t.cols() && row < t.rows());
    }
}
