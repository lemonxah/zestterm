use zestterm_vt::{Color, ColorOverrides, Colors, Rgb, indexed_rgb};

pub type Rgba = [u8; 4];

const fn rgb(hex: u32) -> Rgba {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255]
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub foreground: Rgba,
    pub background: Rgba,
    pub palette: [Rgba; 16],
    pub cursor: Rgba,
    pub cursor_text: Rgba,
    pub selection_foreground: Rgba,
    pub selection_background: Rgba,
    pub match_foreground: Rgba,
    pub match_background: Rgba,
    pub current_match_foreground: Rgba,
    pub current_match_background: Rgba,
    pub status_foreground: Rgba,
    pub status_background: Rgba,
    pub status_muted: Rgba,
    pub status_error: Rgba,
    pub mode_text: Rgba,
    pub mode_insert: Rgba,
    pub mode_normal: Rgba,
    pub mode_visual: Rgba,
    pub mode_search: Rgba,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            foreground: rgb(0xe4e4e8),
            background: rgb(0x121216),
            palette: [
                rgb(0x2a2a32),
                rgb(0xf05f6a),
                rgb(0x8ccf6e),
                rgb(0xf0c45f),
                rgb(0x6aa4f5),
                rgb(0xc68aee),
                rgb(0x5cc8cf),
                rgb(0xc8c8d0),
                rgb(0x6c6c7a),
                rgb(0xff7f88),
                rgb(0xa8e68a),
                rgb(0xffd87d),
                rgb(0x8cbbff),
                rgb(0xd9a6fa),
                rgb(0x7ddee4),
                rgb(0xf6f6fa),
            ],
            cursor: rgb(0xe4e4e8),
            cursor_text: rgb(0x121216),
            selection_foreground: rgb(0xf6f6fa),
            selection_background: rgb(0x3a4a6b),
            match_foreground: rgb(0x121216),
            match_background: rgb(0xb89a55),
            current_match_foreground: rgb(0x121216),
            current_match_background: rgb(0xffd87d),
            status_foreground: rgb(0xc8c8d0),
            status_background: rgb(0x1e1e26),
            status_muted: rgb(0x84849a),
            status_error: rgb(0xff7f88),
            mode_text: rgb(0x121216),
            mode_insert: rgb(0x6aa4f5),
            mode_normal: rgb(0x8ccf6e),
            mode_visual: rgb(0xc68aee),
            mode_search: rgb(0xf0c45f),
        }
    }
}

fn parse(text: &str) -> Option<Rgba> {
    let hex = text.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(rgb(value)),
        8 => Some(value.to_be_bytes()),
        _ => None,
    }
}

impl Theme {
    fn slot(&mut self, name: &str) -> Option<&mut Rgba> {
        if let Some(index) = name.strip_prefix("color") {
            return self.palette.get_mut(index.parse::<usize>().ok()?);
        }
        Some(match name {
            "foreground" => &mut self.foreground,
            "background" => &mut self.background,
            "cursor" => &mut self.cursor,
            "cursor_text" => &mut self.cursor_text,
            "selection_foreground" => &mut self.selection_foreground,
            "selection_background" => &mut self.selection_background,
            "match_foreground" => &mut self.match_foreground,
            "match_background" => &mut self.match_background,
            "current_match_foreground" => &mut self.current_match_foreground,
            "current_match_background" => &mut self.current_match_background,
            "status_foreground" => &mut self.status_foreground,
            "status_background" => &mut self.status_background,
            "status_muted" => &mut self.status_muted,
            "status_error" => &mut self.status_error,
            "mode_text" => &mut self.mode_text,
            "mode_insert" => &mut self.mode_insert,
            "mode_normal" => &mut self.mode_normal,
            "mode_visual" => &mut self.mode_visual,
            "mode_search" => &mut self.mode_search,
            _ => return None,
        })
    }

    pub fn apply(&mut self, colors: &toml::Table) -> Result<(), String> {
        for (name, value) in colors {
            let slot = self
                .slot(name)
                .ok_or_else(|| format!("unknown colour \"{name}\""))?;
            *slot = value
                .as_str()
                .and_then(parse)
                .ok_or_else(|| format!("{name} should look like \"#rrggbb\" or \"#rrggbbaa\""))?;
        }
        Ok(())
    }

    pub fn colors(&self) -> Colors {
        Colors {
            foreground: rgb_of(self.foreground),
            background: rgb_of(self.background),
            cursor: rgb_of(self.cursor),
            palette: self.palette.map(rgb_of),
        }
    }

    pub fn with_overrides(&self, overrides: &ColorOverrides) -> Self {
        let mut theme = self.clone();
        for (index, color) in &overrides.palette {
            if let Some(slot) = theme.palette.get_mut(usize::from(*index)) {
                *slot = opaque(*color);
            }
        }
        for (slot, color) in [
            (&mut theme.foreground, overrides.foreground),
            (&mut theme.background, overrides.background),
            (&mut theme.cursor, overrides.cursor),
        ] {
            if let Some(color) = color {
                *slot = opaque(color);
            }
        }
        theme
    }

    pub fn resolve(&self, color: Color, default: Rgba, overrides: &ColorOverrides) -> Rgba {
        match color {
            Color::Default => default,
            Color::Rgb(r, g, b) => [r, g, b, 255],
            Color::Indexed(index) => match index {
                0..=15 => self.palette[usize::from(index)],
                _ => opaque(
                    overrides
                        .palette
                        .get(&index)
                        .copied()
                        .unwrap_or_else(|| indexed_rgb(index)),
                ),
            },
        }
    }
}

pub fn dim([r, g, b, a]: Rgba) -> Rgba {
    let less = |v: u8| (u16::from(v) * 3 / 5) as u8;
    [less(r), less(g), less(b), a]
}

pub fn faded([r, g, b, a]: Rgba, opacity: f32) -> Rgba {
    [r, g, b, (f32::from(a) * opacity).round() as u8]
}

pub fn mixed(from: Rgba, to: Rgba, share: f32) -> Rgba {
    std::array::from_fn(|i| {
        let (from, to) = (f32::from(from[i]), f32::from(to[i]));
        (from + (to - from) * share).round() as u8
    })
}

pub fn linear(v: u8) -> f64 {
    let c = f64::from(v) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn opaque((r, g, b): Rgb) -> Rgba {
    [r, g, b, 255]
}

pub fn rgb_of([r, g, b, _]: Rgba) -> Rgb {
    (r, g, b)
}
