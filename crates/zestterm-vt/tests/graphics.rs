use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use zestterm_vt::{ImageView, Pixels, Terminal};

const CELL: (f32, f32) = (10.0, 20.0);

fn open(cols: usize, rows: usize) -> Terminal {
    let mut term = Terminal::new(cols, rows, 100);
    term.set_pixel_size(cols as u32 * 10, rows as u32 * 20);
    term
}

fn kitty(term: &mut Terminal, keys: &str, data: &[u8]) -> String {
    let data = STANDARD.encode(data);
    term.feed(format!("\x1b_G{keys};{data}\x1b\\").as_bytes());
    String::from_utf8(term.take_replies()).unwrap()
}

fn zest(term: &mut Terminal, keys: &str, data: &[u8]) -> String {
    let data = STANDARD.encode(data);
    term.feed(format!("\x1b_Z{keys};{data}\x1b\\").as_bytes());
    String::from_utf8(term.take_replies()).unwrap()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, 9]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn only(term: &Terminal) -> ImageView {
    let mut views = term.images(CELL);
    assert_eq!(views.len(), 1);
    views.remove(0)
}

fn first_pixel(view: &ImageView) -> [u8; 4] {
    match &view.pixels {
        Pixels::Srgb8(data) => data[..4].try_into().unwrap(),
        Pixels::LinearF16(_) => panic!("expected 8 bit pixels"),
    }
}

#[test]
fn kitty_shows_raw_pixels_and_moves_the_cursor() {
    let mut t = open(20, 10);
    t.feed(b"ab");
    assert_eq!(
        kitty(&mut t, "a=T,f=24,s=30,v=40,i=7", &[5; 3600]),
        "\x1b_Gi=7;OK\x1b\\"
    );
    assert_eq!(only(&t).target, [20.0, 0.0, 30.0, 40.0]);
    assert_eq!(first_pixel(&only(&t)), [5, 5, 5, 255]);
    assert_eq!(t.cursor_position(), (5, 1));
}

#[test]
fn kitty_boxes_keep_the_shape_of_the_picture() {
    let mut t = open(40, 10);
    kitty(&mut t, "a=T,f=100,c=20,r=5,C=1", &png(50, 100));
    assert_eq!(only(&t).target, [75.0, 0.0, 50.0, 100.0]);
    assert_eq!(t.cursor_position(), (0, 0));
    let mut t = open(40, 20);
    kitty(&mut t, "a=T,f=100,c=10,x=10,y=0,w=20,h=40", &png(50, 100));
    assert_eq!(only(&t).target, [0.0, 0.0, 100.0, 200.0]);
    assert_eq!(only(&t).source, [10.0, 0.0, 20.0, 40.0]);
}

#[test]
fn kitty_chunks_compression_and_queries() {
    use std::io::Write;
    let mut t = open(20, 10);
    let mut zip = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    zip.write_all(&[200; 400]).unwrap();
    let data = STANDARD.encode(zip.finish().unwrap());
    let (a, b) = data.split_at(4);
    t.feed(format!("\x1b_Ga=T,s=10,v=10,o=z,i=1,m=1;{a}\x1b\\\x1b_Gm=0;{b}\x1b\\").as_bytes());
    assert_eq!(t.take_replies(), b"\x1b_Gi=1;OK\x1b\\");
    assert_eq!(first_pixel(&only(&t)), [200; 4]);
    assert_eq!(
        kitty(&mut t, "i=31,s=1,v=1,a=q,t=d,f=24", &[0; 3]),
        "\x1b_Gi=31;OK\x1b\\"
    );
    assert!(kitty(&mut t, "i=31,s=9,v=9,a=q,f=24", &[0; 3]).contains("EINVAL"));
    assert_eq!(kitty(&mut t, "i=31,s=9,v=9,a=q,f=24,q=2", &[0; 3]), "");
    assert_eq!(t.images(CELL).len(), 1);
}

#[test]
fn unreadable_files_all_give_the_same_answer() {
    let mut t = open(20, 10);
    let expected = "\x1b_Gi=1;EBADF:Failed to read image file\x1b\\";
    for path in [
        "/no/such/file",
        "/dev/zero",
        "/etc/passwd",
        "/proc/self/environ",
        "/tmp",
    ] {
        assert_eq!(
            kitty(&mut t, "a=T,f=100,t=f,i=1", path.as_bytes()),
            expected
        );
    }
}

#[test]
fn files_are_read_and_only_marked_temporary_files_are_deleted() {
    let mut t = open(20, 10);
    let base = std::env::temp_dir().join(format!("zt-{}", std::process::id()));
    let plain = base.with_extension("plain.png");
    let marked = base.with_extension("tty-graphics-protocol.png");
    for path in [&plain, &marked] {
        std::fs::write(path, png(10, 20)).unwrap();
        let name = path.to_str().unwrap().as_bytes();
        assert_eq!(
            kitty(&mut t, "a=t,f=100,t=t,i=1", name),
            "\x1b_Gi=1;OK\x1b\\"
        );
    }
    let left = (plain.exists(), marked.exists());
    std::fs::remove_file(&plain).unwrap();
    assert_eq!(left, (true, false));
}

#[test]
fn placements_can_be_reused_replaced_and_deleted() {
    let mut t = open(20, 10);
    kitty(&mut t, "a=t,f=24,s=10,v=20,i=3", &[1; 600]);
    assert!(t.images(CELL).is_empty());
    assert_eq!(kitty(&mut t, "a=p,i=3,p=1", &[]), "\x1b_Gi=3,p=1;OK\x1b\\");
    t.feed(b"\x1b[5;5H");
    kitty(&mut t, "a=p,i=3,p=1,z=-1", &[]);
    assert_eq!((only(&t).target[1], only(&t).z), (80.0, -1));
    kitty(&mut t, "a=p,i=3,p=2", &[]);
    assert_eq!(t.images(CELL).len(), 2);
    kitty(&mut t, "a=d,d=i,i=3,p=2", &[]);
    assert_eq!(t.images(CELL).len(), 1);
    kitty(&mut t, "a=d,d=p,x=5,y=5", &[]);
    assert!(t.images(CELL).is_empty());
    assert!(kitty(&mut t, "a=p,i=3", &[]).contains("OK"));
    kitty(&mut t, "a=d,d=I,i=3", &[]);
    assert!(kitty(&mut t, "a=p,i=3", &[]).contains("ENOENT"));
}

#[test]
fn image_numbers_get_new_ids() {
    let mut t = open(20, 10);
    let one = kitty(&mut t, "a=t,f=24,s=1,v=1,I=13", &[1; 3]);
    let two = kitty(&mut t, "a=t,f=24,s=1,v=1,I=13", &[2; 3]);
    assert!(one.contains(",I=13;OK") && two.contains(",I=13;OK"));
    assert_ne!(one, two);
    kitty(&mut t, "a=p,I=13", &[]);
    assert_eq!(first_pixel(&only(&t))[0], 2);
}

#[test]
fn pictures_scroll_with_the_text_and_return_from_history() {
    let mut t = open(20, 5);
    kitty(&mut t, "a=T,f=24,s=10,v=40", &[1; 1200]);
    t.feed(b"\r\n\r\n\r\n\r\n");
    assert_eq!(only(&t).target, [0.0, 0.0, 10.0, 20.0]);
    assert_eq!(only(&t).source, [0.0, 20.0, 10.0, 20.0]);
    t.feed(b"\r\n\r\n\r\n");
    assert!(t.images(CELL).is_empty());
    t.scroll_view(100);
    assert_eq!(only(&t).target, [0.0, 0.0, 10.0, 40.0]);
    t.scroll_to_bottom();
    t.feed(b"\x1b[H");
    kitty(&mut t, "a=T,f=24,s=10,v=20", &[1; 600]);
    assert_eq!(t.images(CELL).len(), 1);
    t.feed(b"\x1b[2J");
    assert!(t.images(CELL).is_empty());
}

#[test]
fn pictures_stay_beside_their_text_after_a_resize() {
    let mut t = open(20, 6);
    t.feed(b"0123456789abcdef\r\nx");
    kitty(&mut t, "a=T,f=24,s=10,v=20,C=1", &[1; 600]);
    assert_eq!(only(&t).target[1], 20.0);
    t.resize(10, 6);
    t.set_pixel_size(100, 120);
    assert_eq!(only(&t).target[1], 40.0);
    t.resize(20, 6);
    assert_eq!(only(&t).target[1], 20.0);
}

#[test]
fn the_alternate_screen_has_its_own_pictures() {
    let mut t = open(20, 5);
    kitty(&mut t, "a=T,f=24,s=10,v=20,C=1", &[1; 600]);
    t.feed(b"\x1b[?1049h");
    assert!(t.images(CELL).is_empty());
    t.feed(b"\x1b[3;1H");
    kitty(&mut t, "a=T,f=24,s=10,v=20,C=1", &[1; 600]);
    t.feed(b"\x1b[5;1H\n");
    assert_eq!(only(&t).target[1], 20.0);
    t.feed(b"\x1b[?1049l\x1b[?1049h");
    assert!(t.images(CELL).is_empty());
    t.feed(b"\x1b[?1049l");
    assert_eq!(only(&t).target[1], 0.0);
}

#[test]
fn placeholders_draw_the_picture_where_the_text_is() {
    let mut t = open(20, 5);
    kitty(
        &mut t,
        "a=T,U=1,i=42,c=2,r=2,f=24,s=20,v=40,q=2",
        &[1; 2400],
    );
    assert!(t.images(CELL).is_empty());
    let mark = "\u{10eeee}";
    t.feed(
        format!("\x1b[2;4H\x1b[38;5;42m{mark}\u{305}\u{305}{mark}\x1b[3;4H{mark}\u{30d}{mark}")
            .as_bytes(),
    );
    let views = t.images(CELL);
    let parts: Vec<_> = views.iter().map(|v| (v.target, v.source)).collect();
    assert_eq!(
        parts,
        [
            ([30.0, 20.0, 20.0, 20.0], [0.0, 0.0, 20.0, 20.0]),
            ([30.0, 40.0, 20.0, 20.0], [0.0, 20.0, 20.0, 20.0]),
        ]
    );
}

#[test]
fn sixel_pictures() {
    let mut t = open(20, 5);
    t.feed(b"  \x1bPq\"1;1;4;12#1;2;100;0;0!4~-#1!2~$#2;2;0;100;0??!2~\x1b\\");
    let view = only(&t);
    assert_eq!((view.width, view.height), (4, 12));
    assert_eq!(first_pixel(&view), [255, 0, 0, 255]);
    let Pixels::Srgb8(data) = &view.pixels else {
        panic!()
    };
    assert_eq!(data[data.len() - 4..], [0, 255, 0, 255]);
    assert_eq!(view.target, [20.0, 0.0, 4.0, 12.0]);
    t.feed(b"\r   x");
    assert!(t.images(CELL).is_empty());
}

#[test]
fn iterm_pictures() {
    let mut t = open(40, 10);
    let data = STANDARD.encode(png(50, 100));
    t.feed(format!("\x1b]1337;File=inline=1;width=50%;height=100px:{data}\x07").as_bytes());
    assert_eq!(only(&t).target, [75.0, 0.0, 50.0, 100.0]);
    assert_eq!(t.cursor_position(), (20, 4));
    let mut t = open(40, 10);
    let (a, b) = data.split_at(40);
    t.feed(
        format!("\x1b]1337;MultipartFile=inline=1;width=5\x07\x1b]1337;FilePart={a}\x07\x1b]1337;FilePart={b}\x07\x1b]1337;FileEnd\x07")
            .as_bytes(),
    );
    assert_eq!(only(&t).target, [0.0, 0.0, 50.0, 100.0]);
    let mut t = open(40, 10);
    t.feed(format!("\x1b]1337;File=name=eA==:{data}\x07").as_bytes());
    assert!(t.images(CELL).is_empty());
}

#[test]
fn zest_pictures() {
    let mut t = open(40, 10);
    assert!(zest(&mut t, "op=query", &[]).starts_with("\x1b_Zid=0,status=ok,version=1,cell=10x20"));
    let reply = zest(
        &mut t,
        "op=show,id=5,cols=20,rows=5,fit=cover,layer=below",
        &png(50, 100),
    );
    assert_eq!(reply, "\x1b_Zid=5,status=ok\x1b\\");
    let view = only(&t);
    assert_eq!(view.target, [0.0, 0.0, 200.0, 100.0]);
    assert_eq!(view.source, [0.0, 37.5, 50.0, 25.0]);
    assert_eq!(view.z, -1);
    assert_eq!(t.cursor_position(), (20, 4));
    assert_eq!(
        zest(&mut t, "op=place,id=9", &[]),
        "\x1b_Zid=9,status=error;no such image\x1b\\"
    );
    zest(&mut t, "op=delete,id=5", &[]);
    assert!(t.images(CELL).is_empty());
}

#[test]
fn zest_pictures_can_be_brighter_than_white() {
    let mut t = open(40, 10);
    let pixel = |value: u16| [value, value, value, 65535].map(u16::to_le_bytes).concat();
    let mut value = |code: u16, color: &str| {
        let keys = format!("op=show,id=1,format=rgba16,width=1,height=1,color={color},cursor=stay");
        assert_eq!(
            zest(&mut t, &keys, &pixel(code)),
            "\x1b_Zid=1,status=ok\x1b\\"
        );
        match only(&t).pixels {
            Pixels::LinearF16(data) => data[0].to_f32(),
            Pixels::Srgb8(_) => panic!(),
        }
    };
    assert!((value(38055, "pq") - 1.0).abs() < 0.02);
    assert!((value(49267, "pq") - 1000.0 / 203.0).abs() < 0.1);
    assert!((value(65535, "srgb") - 1.0).abs() < 0.001);
    assert!((value(32768, "linear") - 0.5).abs() < 0.001);
}

#[test]
fn random_image_commands_never_panic() {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % n
    };
    let mut t = open(12, 6);
    for round in 0..20_000 {
        let keys = b"atfsvicrxywhXYzpmqCUdIoSOPe";
        let values = [
            "0",
            "1",
            "2",
            "3",
            "24",
            "32",
            "100",
            "-5",
            "T",
            "p",
            "d",
            "t",
            "q",
            "A",
            "z",
            "4294967295",
        ];
        let mut text: Vec<String> = Vec::new();
        for _ in 0..next(9) {
            text.push(format!(
                "{}={}",
                char::from(keys[next(keys.len())]),
                values[next(values.len())]
            ));
        }
        match next(8) {
            0 => t.feed(b"\r\n\r\nhello\x1b[2;4r\n\n\n\x1b[r"),
            1 => t.feed(b"\x1b[3L\x1b[2M\x1b[2S\x1b[1T"),
            2 => {
                t.resize(next(20) + 1, next(8) + 1);
                t.set_pixel_size(next(300) as u32, next(200) as u32);
            }
            3 => t.feed([&b"\x1b[?1049h"[..], b"\x1b[?1049l", b"\x1b[2J", b"\x1b[3J"][next(4)]),
            4 => {
                let bytes: Vec<u8> = (0..next(60))
                    .map(|_| b"#;!-$~?0123456789\"@A"[next(20)])
                    .collect();
                t.feed(b"\x1bPq");
                t.feed(&bytes);
                t.feed(b"\x1b\\");
            }
            _ => {
                let data = vec![round as u8; next(80)];
                kitty(&mut t, &format!("s=2,v=2,{}", text.join(",")), &data);
            }
        }
        for view in t.images(CELL) {
            assert!(
                view.target
                    .iter()
                    .chain(&view.source)
                    .all(|v| v.is_finite())
            );
        }
    }
}
