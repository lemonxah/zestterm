use std::time::{Duration, Instant};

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

fn pixels(view: &ImageView) -> Vec<[u8; 4]> {
    match &view.pixels {
        Pixels::Srgb8(data) => data.as_chunks::<4>().0.to_vec(),
        Pixels::LinearF16(_) => panic!("expected 8 bit pixels"),
    }
}

fn solid(color: [u8; 4], count: usize) -> Vec<u8> {
    color.repeat(count)
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const CLEAR: [u8; 4] = [0; 4];

fn film(colors: &[[u8; 4]]) -> Terminal {
    let mut t = open(20, 10);
    kitty(&mut t, "a=T,f=32,s=2,v=2,i=1,q=2", &solid(colors[0], 4));
    kitty(&mut t, "a=a,i=1,r=1,z=10", &[]);
    for color in &colors[1..] {
        let reply = kitty(&mut t, "a=f,i=1,s=2,v=2,z=10", &solid(*color, 4));
        assert!(reply.ends_with(";OK\x1b\\"), "{reply:?}");
    }
    t
}

fn at(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}

#[test]
fn frames_play_in_order_and_loop() {
    let mut t = film(&[RED, GREEN, BLUE]);
    let start = Instant::now();
    assert_eq!(t.animate(start), None);
    assert_eq!(first_pixel(&only(&t)), RED);
    assert_eq!(kitty(&mut t, "a=a,i=1,s=3", &[]), "");
    let mut shown = Vec::new();
    for ms in [0, 10, 20, 30, 45] {
        assert!(t.animate(at(start, ms)).is_some());
        shown.push(first_pixel(&only(&t)));
    }
    assert_eq!(shown, [RED, GREEN, BLUE, RED, GREEN]);
    kitty(&mut t, "a=a,i=1,s=1", &[]);
    assert_eq!(t.animate(at(start, 90)), None);
    assert_eq!(first_pixel(&only(&t)), GREEN);
    kitty(&mut t, "a=a,i=1,c=3", &[]);
    assert_eq!(first_pixel(&only(&t)), BLUE);
}

#[test]
fn every_frame_is_its_own_picture_that_is_kept() {
    let mut t = film(&[RED, GREEN]);
    kitty(&mut t, "a=a,i=1,s=3", &[]);
    let start = Instant::now();
    let mut serials = Vec::new();
    for ms in [0, 10, 20, 30] {
        t.animate(at(start, ms));
        serials.push(only(&t).serial);
    }
    assert_ne!(serials[0], serials[1]);
    assert_eq!(serials[..2], serials[2..]);
}

#[test]
fn an_animation_out_of_sight_asks_for_no_redraws() {
    let mut t = film(&[RED, GREEN]);
    kitty(&mut t, "a=a,i=1,s=3", &[]);
    let start = Instant::now();
    assert!(t.animate(start).is_some());
    t.feed(&b"\r\n".repeat(30));
    assert!(t.images(CELL).is_empty());
    assert_eq!(t.animate(at(start, 50)), None);
    t.scroll_view(100);
    assert!(t.animate(at(start, 60_000)).is_some());
    t.scroll_to_bottom();
    t.feed(b"\x1b[?1049h");
    assert_eq!(t.animate(at(start, 61_000)), None);
}

#[test]
fn a_limited_animation_stops() {
    let mut t = film(&[RED, GREEN]);
    kitty(&mut t, "a=a,i=1,s=3,v=3", &[]);
    let start = Instant::now();
    let mut greens = 0;
    for ms in (0..200).step_by(10) {
        let next = t.animate(at(start, ms));
        greens += usize::from(first_pixel(&only(&t)) == GREEN);
        assert_eq!(next.is_some(), ms < 40, "{ms}");
    }
    assert_eq!(greens, 18);
}

#[test]
fn frames_are_drawn_over_a_base_or_a_color() {
    let mut t = film(&[RED]);
    kitty(&mut t, "a=f,i=1,s=1,v=1,x=1,y=1,c=1,q=2", &GREEN);
    kitty(&mut t, "a=f,i=1,s=1,v=1,Y=65535,q=2", &GREEN);
    kitty(&mut t, "a=f,i=1,s=1,v=1,q=2", &GREEN);
    let mut frame = |number: u32| {
        kitty(&mut t, &format!("a=a,i=1,c={number}"), &[]);
        pixels(&only(&t))
    };
    assert_eq!(frame(2), [RED, RED, RED, GREEN]);
    assert_eq!(frame(3), [GREEN, BLUE, BLUE, BLUE]);
    assert_eq!(frame(4), [GREEN, CLEAR, CLEAR, CLEAR]);
    assert_eq!(frame(1), [RED; 4]);
}

#[test]
fn frames_blend_or_replace() {
    let half = [0, 0, 255, 128];
    let mut t = film(&[RED]);
    kitty(&mut t, "a=f,i=1,s=2,v=2,c=1", &solid(half, 4));
    kitty(&mut t, "a=f,i=1,s=2,v=2,c=1,X=1", &solid(half, 4));
    kitty(&mut t, "a=a,i=1,c=2", &[]);
    assert_eq!(pixels(&only(&t)), [[127, 0, 128, 255]; 4]);
    kitty(&mut t, "a=a,i=1,c=3", &[]);
    assert_eq!(pixels(&only(&t)), [half; 4]);
}

#[test]
fn a_frame_can_be_changed_in_place() {
    let mut t = film(&[RED, BLUE]);
    kitty(&mut t, "a=a,i=1,c=2", &[]);
    let before = only(&t).serial;
    let reply = kitty(&mut t, "a=f,i=1,r=2,s=1,v=1,x=1", &GREEN);
    assert_eq!(reply, "\x1b_Gi=1,r=2;OK\x1b\\");
    assert_eq!(pixels(&only(&t)), [BLUE, GREEN, BLUE, BLUE]);
    assert_ne!(only(&t).serial, before);
    let reply = kitty(&mut t, "a=f,i=1,s=2,v=2", &solid(RED, 4));
    assert_eq!(reply, "\x1b_Gi=1,r=3;OK\x1b\\");
}

#[test]
fn parts_of_frames_can_be_copied() {
    let mut t = film(&[RED, BLUE]);
    let ok = "\x1b_Gi=1;OK\x1b\\";
    assert_eq!(
        kitty(&mut t, "a=c,i=1,r=1,c=2,w=1,h=1,X=1,Y=1,x=0,y=1", &[]),
        ok
    );
    kitty(&mut t, "a=a,i=1,c=2", &[]);
    assert_eq!(pixels(&only(&t)), [BLUE, BLUE, RED, BLUE]);
    assert_eq!(kitty(&mut t, "a=c,i=1,r=2,c=2,w=1,h=1,Y=1,x=1", &[]), ok);
    assert_eq!(pixels(&only(&t)), [BLUE, RED, RED, BLUE]);
    for (keys, error) in [
        ("r=9,c=1", "ENOENT"),
        ("r=1,c=9", "ENOENT"),
        ("r=1,c=2,w=2,x=1", "EINVAL"),
        ("r=1,c=2,h=2,Y=1", "EINVAL"),
        ("r=2,c=2,w=2,h=1", "EINVAL"),
    ] {
        let reply = kitty(&mut t, &format!("a=c,i=1,{keys}"), &[]);
        assert!(reply.contains(error), "{keys}: {reply:?}");
    }
}

#[test]
fn bad_frames_are_refused() {
    let mut t = film(&[RED]);
    for (keys, data, error) in [
        ("a=f,i=9,s=2,v=2", solid(RED, 4), "ENOENT"),
        ("a=a,i=9,s=3", Vec::new(), "ENOENT"),
        ("a=f,i=1,s=3,v=2", solid(RED, 6), "EINVAL"),
        ("a=f,i=1,s=2,v=2", solid(RED, 1), "EINVAL"),
        ("a=f,i=1,s=2,v=2,c=5", solid(RED, 4), "EINVAL"),
    ] {
        let reply = kitty(&mut t, keys, &data);
        assert!(reply.contains(error), "{keys}: {reply:?}");
    }
    assert_eq!(kitty(&mut t, "a=f,s=2,v=2", &solid(RED, 4)), "");
}

#[test]
fn frames_arrive_in_chunks() {
    let mut t = film(&[RED]);
    let data = STANDARD.encode(solid(GREEN, 4));
    let (a, b) = data.split_at(8);
    t.feed(format!("\x1b_Ga=f,i=1,s=2,v=2,m=1;{a}\x1b\\\x1b_Ga=f,m=0;{b}\x1b\\").as_bytes());
    assert_eq!(t.take_replies(), b"\x1b_Gi=1,r=2;OK\x1b\\");
    kitty(&mut t, "a=a,i=1,c=2", &[]);
    assert_eq!(pixels(&only(&t)), [GREEN; 4]);
}

#[test]
fn frames_can_be_deleted() {
    let mut t = film(&[RED, GREEN, BLUE]);
    kitty(&mut t, "a=a,i=1,c=3", &[]);
    kitty(&mut t, "a=d,d=f,i=1,r=2", &[]);
    assert_eq!(first_pixel(&only(&t)), BLUE);
    kitty(&mut t, "a=d,d=f,i=1", &[]);
    assert_eq!(first_pixel(&only(&t)), BLUE);
    kitty(&mut t, "a=d,d=f,i=1", &[]);
    assert_eq!(t.images(CELL).len(), 1);
    kitty(&mut t, "a=d,d=F,i=1", &[]);
    assert!(t.images(CELL).is_empty());
    assert!(kitty(&mut t, "a=p,i=1", &[]).contains("ENOENT"));
}

#[test]
fn programs_can_ask_what_is_supported() {
    let mut t = open(20, 10);
    for (asked, answer) in [
        ("e=f,r=1,X=1", "i=31,e=f,r=1,X=1"),
        ("e=a,s=3,v=1", "i=31,e=a,s=3,v=1"),
        ("e=a,s=9", "i=31,e=a"),
        ("e=c,C=1", "i=31,e=c,C=1"),
        ("e=T,U=1,P=3", "i=31,e=T,U=1"),
        ("e=r", "i=31"),
    ] {
        let reply = kitty(&mut t, &format!("a=q,i=31,{asked}"), &[]);
        assert_eq!(reply, format!("\x1b_G{answer};OK\x1b\\"));
    }
    assert_eq!(kitty(&mut t, "a=q,i=31,e=f,q=1", &[]), "");
}

fn gif(repeat: Option<image::codecs::gif::Repeat>, delay: u32) -> Vec<u8> {
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    let mut out = Vec::new();
    let mut encoder = GifEncoder::new(&mut out);
    if let Some(repeat) = repeat {
        encoder.set_repeat(repeat).unwrap();
    }
    for color in [RED, GREEN, BLUE] {
        let picture = RgbaImage::from_pixel(4, 4, Rgba(color));
        let delay = Delay::from_numer_denom_ms(delay, 1);
        let frame = Frame::from_parts(picture, 0, 0, delay);
        encoder.encode_frame(frame).unwrap();
    }
    drop(encoder);
    out
}

#[test]
fn animated_files_play() {
    use image::codecs::gif::Repeat;
    let forever = gif(Some(Repeat::Infinite), 50);
    let data = STANDARD.encode(&forever);
    let mut t = open(20, 10);
    t.feed(format!("\x1b]1337;File=inline=1:{data}\x07").as_bytes());
    let start = Instant::now();
    let mut shown = Vec::new();
    for ms in [0, 50, 100, 150] {
        assert!(t.animate(at(start, ms)).is_some());
        shown.push(first_pixel(&only(&t)));
    }
    assert_eq!(shown, [RED, GREEN, BLUE, RED]);

    let mut t = open(20, 10);
    zest(&mut t, "op=show,id=1", &forever);
    assert!(t.animate(start).is_some());
    let mut t = open(20, 10);
    zest(&mut t, "op=show,id=1,animate=no", &forever);
    assert_eq!(t.animate(start), None);
    assert_eq!(first_pixel(&only(&t)), RED);
}

#[test]
fn animated_files_repeat_as_often_as_they_say() {
    use image::codecs::gif::Repeat;
    let start = Instant::now();
    for (repeat, plays) in [(None, 1), (Some(Repeat::Finite(2)), 3)] {
        let mut t = open(20, 10);
        zest(&mut t, "op=show,id=1", &gif(repeat, 50));
        let steps = (0..100).take_while(|step| t.animate(at(start, step * 50)).is_some());
        assert_eq!(steps.count(), plays * 3, "{plays}");
        assert_eq!(first_pixel(&only(&t)), BLUE);
    }
    let mut t = open(20, 10);
    zest(&mut t, "op=show,id=1", &gif(Some(Repeat::Infinite), 0));
    assert_eq!(t.animate(start), Some(at(start, 100)));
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
    let start = Instant::now();
    for round in 0..20_000 {
        let keys = b"atfsvicrxywhXYzpmqCUdIoSOPeaaii";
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
            "a",
            "f",
            "c",
            "F",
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
        t.animate(start + Duration::from_millis(round * 7));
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
