use std::time::{Duration, Instant};

use zestterm_vt::{Colors, Row, Terminal};

const TEXT: &str = concat!(
    "plain \x1b[1;31mred\x1b[m \x1b[4:3;58:2::1:2:3mcurly\x1b[m\r\n",
    "wide 漢字 👩‍👩‍👧 e\u{301}\r\n",
    "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\r\n",
    "\x1b]2;a title\x07\x1b[?2004h\x1b[?1h\x1b[>1u\x1b]4;3;#102030\x07",
    "\x1b[2;4r\x1b[3;5Hinside\x1b[r\x1b7\x1b[?1049halternate\x1b[H\x1b[?1049l",
    "a line that is long enough to wrap around the edge of the screen\r\n",
);

fn rows(terminal: &Terminal) -> Vec<Row> {
    (terminal.first_line()..=terminal.last_line())
        .filter_map(|line| terminal.line(line).cloned())
        .collect()
}

fn same(a: &Terminal, b: &Terminal) {
    assert_eq!(rows(a), rows(b));
    assert_eq!(a.cursor(), b.cursor());
    assert_eq!(a.modes(), b.modes());
    assert_eq!(a.title(), b.title());
    assert_eq!(a.color_overrides(), b.color_overrides());
    assert_eq!(a.keyboard_flags(), b.keyboard_flags());
    assert_eq!(a.on_alternate_screen(), b.on_alternate_screen());
    assert_eq!(a.first_line(), b.first_line());
}

#[test]
fn a_restored_terminal_continues_from_any_byte() {
    let text = TEXT.repeat(3);
    let bytes = text.as_bytes();
    for cut in 0..bytes.len() {
        let mut original = Terminal::new(24, 5, 8);
        original.set_colors(Colors::default());
        original.feed(&bytes[..cut]);
        let _ = original.take_replies();
        let mut restored = Terminal::restore(&original.save()).unwrap();
        same(&original, &restored);
        original.feed(&bytes[cut..]);
        restored.feed(&bytes[cut..]);
        same(&original, &restored);
        assert_eq!(original.take_replies(), restored.take_replies());
    }
}

#[test]
fn pictures_are_kept_with_new_serials() {
    let mut original = Terminal::new(20, 5, 0);
    original.set_pixel_size(200, 100);
    original.feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=7;/wAA/w==\x1b\\");
    let restored = Terminal::restore(&original.save()).unwrap();
    let (before, after) = (original.images((10.0, 20.0)), restored.images((10.0, 20.0)));
    assert_eq!((before.len(), after.len()), (1, 1));
    assert_eq!(before[0].target, after[0].target);
    assert_ne!(before[0].serial, after[0].serial);
}

#[test]
fn animations_go_on_after_a_restore() {
    let mut original = Terminal::new(20, 5, 0);
    original.set_pixel_size(200, 100);
    original.feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=7;/wAA/w==\x1b\\");
    original.feed(b"\x1b_Ga=f,s=1,v=1,i=7,z=20;AAD//w==\x1b\\\x1b_Ga=a,i=7,r=1,z=20,s=3\x1b\\");
    let mut restored = Terminal::restore(&original.save()).unwrap();
    let start = Instant::now();
    let mut serials = Vec::new();
    for ms in [0, 20, 40] {
        assert!(
            restored
                .animate(start + Duration::from_millis(ms))
                .is_some()
        );
        serials.push(restored.images((10.0, 20.0))[0].serial);
    }
    assert_ne!(serials[0], serials[1]);
    assert_eq!(serials[0], serials[2]);
}

#[test]
fn damaged_data_is_refused() {
    let saved = Terminal::new(10, 4, 0).save();
    assert!(Terminal::restore(&saved[..saved.len() / 2]).is_none());
    assert!(Terminal::restore(&[]).is_none());
}

#[test]
fn a_full_scrollback_is_saved_quickly() {
    let mut terminal = Terminal::new(120, 40, 10_000);
    for line in 0..11_000 {
        terminal.feed(format!("\x1b[3{}m{line} {}\r\n", line % 8, "word ".repeat(20)).as_bytes());
    }
    terminal.compact();
    let start = Instant::now();
    let saved = terminal.save();
    let restored = Terminal::restore(&saved).unwrap();
    println!("{} bytes in {:?}", saved.len(), start.elapsed());
    same(&terminal, &restored);
}
