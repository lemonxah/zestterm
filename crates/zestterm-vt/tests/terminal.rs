use zestterm_vt::{
    Color, Colors, CursorShape, Event, Flags, MouseMode, Point, Terminal, clipboard_reply, link_at,
};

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
    assert!(row.cells[2].flags.contains(Flags::CURLY));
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
        "\x1b[3;4R\x1b[0n\x1b[?62;4;22c\x1b[?2026;2$y\x1b[?9999;0$y\x1b[8;24;80t"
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
    assert_eq!(t.cursor().unwrap().shape, Some(CursorShape::Bar));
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
        assert!(t.visible_rows().all(|r| r.cells.len() <= t.cols()));
        let screen = t.screen_top()..t.screen_top() + t.rows();
        assert!(
            screen
                .map(|line| t.line(line).unwrap())
                .all(|r| r.cells.len() == t.cols())
        );
        assert_eq!(t.visible_rows().count(), t.rows());
        let (col, row) = t.cursor_position();
        assert!(col < t.cols() && row < t.rows());
    }
}

fn replies(input: &str) -> String {
    let mut t = term(20, 5, input);
    String::from_utf8(t.take_replies()).unwrap()
}

#[test]
fn keyboard_protocol_keeps_a_stack_per_screen() {
    assert_eq!(replies("\x1b[?u"), "\x1b[?0u");
    assert_eq!(
        replies("\x1b[>1u\x1b[>5u\x1b[?u\x1b[<u\x1b[?u"),
        "\x1b[?5u\x1b[?1u"
    );
    assert_eq!(
        replies("\x1b[=1u\x1b[=4;2u\x1b[?u\x1b[=1;3u\x1b[?u"),
        "\x1b[?5u\x1b[?4u"
    );
    assert_eq!(
        replies("\x1b[>1u\x1b[?1049h\x1b[?u\x1b[>8u\x1b[?1049l\x1b[?u"),
        "\x1b[?0u\x1b[?1u"
    );
    assert_eq!(replies("\x1b[>1u\x1b[<9u\x1b[?u"), "\x1b[?0u");
    assert_eq!(replies("\x1b[s\x1b[5;5H\x1b[u\x1b[6n"), "\x1b[1;1R");
}

#[test]
fn colours_can_be_queried_changed_and_reset() {
    let mut t = term(20, 5, "\x1b]4;1;#ff8000\x07\x1b]4;1;?\x07");
    assert_eq!(t.take_replies(), b"\x1b]4;1;rgb:ffff/8080/0000\x1b\\");
    assert_eq!(t.color_overrides().palette[&1], (255, 128, 0));
    t.feed(b"\x1b]104\x07\x1b]11;rgb:1/2/3\x07\x1b]11;?\x07");
    assert!(t.color_overrides().palette.is_empty());
    assert_eq!(t.take_replies(), b"\x1b]11;rgb:1111/2222/3333\x1b\\");
    t.feed(b"\x1b]111\x07");
    assert_eq!(t.color_overrides().background, None);
    assert_eq!(
        replies("\x1b]4;196;?\x07"),
        "\x1b]4;196;rgb:ffff/0000/0000\x1b\\"
    );
}

#[test]
fn applications_can_copy_and_ask_for_the_clipboard() {
    let mut t = term(
        20,
        5,
        "\x1b]52;c;aGVsbG8=\x07\x1b]52;c;?\x07\x1b]52;c;!!\x07",
    );
    let copy = Event::Copy {
        primary: false,
        text: "hello".into(),
    };
    let ask = Event::ReadClipboard { primary: false };
    assert_eq!(t.take_events(), [copy, ask]);
    assert_eq!(clipboard_reply(false, "hello"), b"\x1b]52;c;aGVsbG8=\x1b\\");
    assert!(t.take_replies().is_empty());
}

#[test]
fn bells_and_notifications() {
    let mut t = term(
        20,
        5,
        "\x07\x07\x1b]9;done\x07\x1b]9;4;1;50\x07\x1b]777;notify;Hi;there\x07",
    );
    let note = |title: &str, body: &str| Event::Notify {
        title: title.into(),
        body: body.into(),
    };
    assert_eq!(
        t.take_events(),
        [Event::Bell, note("", "done"), note("Hi", "there")]
    );
}

#[test]
fn links_survive_a_style_reset_and_are_found() {
    let t = term(
        40,
        5,
        "go \x1b]8;;https://a.b/c\x07\x1b[1mhere\x1b[0m now\x1b]8;;\x07 (see https://x.y/z_(1)).",
    );
    let at = |col| link_at(&t, Point { line: 0, col }).map(|(uri, a, b)| (uri, a.col, b.col));
    assert_eq!(at(3), Some(("https://a.b/c".into(), 3, 10)));
    assert_eq!(at(9), Some(("https://a.b/c".into(), 3, 10)));
    assert_eq!(at(12), None);
    assert_eq!(at(20), Some(("https://x.y/z_(1)".into(), 17, 33)));
    let unsafe_link = term(20, 2, "\x1b]8;;file:///bin/sh\x07x\x1b]8;;\x07");
    assert_eq!(link_at(&unsafe_link, Point { line: 0, col: 0 }), None);
}

#[test]
fn joined_emoji_take_two_columns() {
    for text in ["👨‍👩‍👧‍👦", "👍🏽", "🇿🇦", "⚠️", "❤️", "👩‍❤️‍👩"]
    {
        let t = term(20, 2, &format!("{text}|"));
        assert_eq!(t.cursor_position(), (3, 0), "{text}");
        assert_eq!(t.row_text(0), format!("{text}|"));
    }
    assert_eq!(term(20, 2, "🇿🇦🇳🇱|").cursor_position(), (5, 0));
    assert_eq!(term(20, 2, "⚠|").cursor_position(), (2, 0));
    assert_eq!(term(20, 2, "👍\x1b[1;1H🏽").cursor_position(), (2, 0));
}

#[test]
fn status_strings_and_underline_styles() {
    assert_eq!(
        replies("\x1b[1;4:3;48:2:1:2:3;58:5:9m\x1bP$qm\x1b\\"),
        "\x1bP1$r0;1;4:3;48:2:1:2:3;58:5:9m\x1b\\"
    );
    assert_eq!(replies("\x1b[2;4r\x1bP$qr\x1b\\"), "\x1bP1$r2;4r\x1b\\");
    assert_eq!(replies("\x1bP$qz\x1b\\"), "\x1bP0$r\x1b\\");
    let t = term(20, 2, "\x1b[4:3ma\x1b[4mb\x1b[24mc");
    let row = t.visible_rows().next().unwrap();
    assert!(row.cells[0].flags.contains(Flags::CURLY));
    assert!(!row.cells[1].flags.contains(Flags::CURLY));
    assert!(row.cells[1].flags.contains(Flags::UNDERLINE));
    assert_eq!(row.cells[2].flags, Flags::default());
}

#[test]
fn applications_are_told_about_theme_and_size_changes() {
    let mut t = term(20, 5, "\x1b[?2031h\x1b[?996n");
    assert_eq!(t.take_replies(), b"\x1b[?997;1n");
    t.set_colors(Colors {
        background: (250, 250, 250),
        ..Colors::default()
    });
    assert_eq!(t.take_replies(), b"\x1b[?997;2n");
    t.feed(b"\x1b[?2048h");
    t.take_replies();
    t.resize(30, 6);
    t.set_pixel_size(300, 120);
    assert_eq!(t.take_replies(), b"\x1b[48;6;30;120;300t");
}

#[test]
fn scrollback_length_can_change_while_running() {
    let mut t = Terminal::new(10, 2, 100);
    for i in 0..50 {
        t.feed(format!("n{i}\r\n").as_bytes());
    }
    t.scroll_view(40);
    t.set_scrollback(5);
    assert_eq!((t.history_len(), t.scroll_offset()), (5, 5));
    assert_eq!(t.row_text(0), "n44");
    t.set_scrollback(20);
    for i in 50..90 {
        t.feed(format!("n{i}\r\n").as_bytes());
    }
    assert_eq!(t.history_len(), 20);
    t.scroll_view(100);
    assert_eq!(t.row_text(0), "n69");
}

#[test]
fn history_keeps_only_the_used_part_of_a_line() {
    assert_eq!(size_of::<zestterm_vt::Cell>(), 24);
    let mut t = term(80, 2, "short\r\n\x1b[44mblue\x1b[K\x1b[0m\r\n\r\nend");
    assert_eq!(t.compact(), 2);
    let used: Vec<_> = (0..3).map(|i| t.line(i).unwrap().cells.len()).collect();
    assert_eq!(used, [5, 80, 80]);
    assert_eq!(t.history_len(), 2);
    t.resize(80, 4);
    assert!((0..4).all(|i| t.line(i).unwrap().cells.len() == 80));
    assert_eq!(t.row_text(0), "short");
}

#[test]
fn split_and_broken_characters_read_the_same_in_any_chunks() {
    let mut data = "é你😀│x\u{301}".as_bytes().to_vec();
    data.extend(b"\xe4\xbdA\xffB\xc3\xc3\xa9\xf0\x9f\x98");
    data.extend("好".as_bytes());
    let mut whole = Terminal::new(40, 2, 0);
    whole.feed(&data);
    for size in 1..data.len() {
        let mut t = Terminal::new(40, 2, 0);
        data.chunks(size).for_each(|chunk| t.feed(chunk));
        assert_eq!(t.row_text(0), whole.row_text(0), "chunks of {size}");
    }
    assert!(whole.row_text(0).starts_with("é你😀│x\u{301}"));
}
