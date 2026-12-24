use zestterm_vt::Color;

pub type Rgb = (u8, u8, u8);

pub const FOREGROUND: Rgb = (0xe4, 0xe4, 0xe8);
pub const BACKGROUND: Rgb = (0x12, 0x12, 0x16);

const ANSI: [Rgb; 16] = [
    (0x2a, 0x2a, 0x32),
    (0xf0, 0x5f, 0x6a),
    (0x8c, 0xcf, 0x6e),
    (0xf0, 0xc4, 0x5f),
    (0x6a, 0xa4, 0xf5),
    (0xc6, 0x8a, 0xee),
    (0x5c, 0xc8, 0xcf),
    (0xc8, 0xc8, 0xd0),
    (0x6c, 0x6c, 0x7a),
    (0xff, 0x7f, 0x88),
    (0xa8, 0xe6, 0x8a),
    (0xff, 0xd8, 0x7d),
    (0x8c, 0xbb, 0xff),
    (0xd9, 0xa6, 0xfa),
    (0x7d, 0xde, 0xe4),
    (0xf6, 0xf6, 0xfa),
];

pub fn resolve(color: Color, default: Rgb) -> Rgb {
    match color {
        Color::Default => default,
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => match index {
            0..=15 => ANSI[usize::from(index)],
            16..=231 => {
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                let cube = index - 16;
                (level(cube / 36), level(cube / 6 % 6), level(cube % 6))
            }
            232..=255 => {
                let gray = 8 + (index - 232) * 10;
                (gray, gray, gray)
            }
        },
    }
}

pub fn dim((r, g, b): Rgb) -> Rgb {
    let half = |v: u8| (u16::from(v) * 3 / 5) as u8;
    (half(r), half(g), half(b))
}
