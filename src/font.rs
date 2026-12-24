use std::collections::HashMap;
use std::process::Command;

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight,
    Wrap,
};
use zestterm_vt::{Cell, Flags};

pub const ATLAS_SIZE: u32 = 2048;

#[derive(Clone, Copy, Debug)]
pub struct Sprite {
    pub offset: (f32, f32),
    pub size: (u32, u32),
    pub source: (u32, u32),
    pub colored: bool,
}

pub struct Upload {
    pub origin: (u32, u32),
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    ch: char,
    combining: Option<Box<str>>,
    bold: bool,
    italic: bool,
}

#[derive(Default)]
struct Shelf {
    x: u32,
    y: u32,
    height: u32,
}

impl Shelf {
    fn place(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width + 1 > ATLAS_SIZE {
            return None;
        }
        if self.x + width + 1 > ATLAS_SIZE {
            self.y += self.height;
            self.x = 0;
            self.height = 0;
        }
        if self.y + height + 1 > ATLAS_SIZE {
            return None;
        }
        let origin = (self.x, self.y);
        self.x += width + 1;
        self.height = self.height.max(height + 1);
        Some(origin)
    }
}

pub struct Fonts {
    system: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    family: String,
    icons: Option<String>,
    glyphs: HashMap<Key, Vec<Sprite>>,
    shelf: Shelf,
    full: bool,
    pub uploads: Vec<Upload>,
    pub cell: (u32, u32),
}

fn default_family() -> String {
    if let Ok(family) = std::env::var("ZESTTERM_FONT") {
        return family;
    }
    Command::new("fc-match")
        .args(["-f", "%{family[0]}", "monospace"])
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "monospace".into())
}

fn icon_family(system: &FontSystem) -> Option<String> {
    let names: Vec<&str> = system
        .db()
        .faces()
        .flat_map(|face| face.families.iter().map(|(name, _)| name.as_str()))
        .filter(|name| name.contains("Nerd Font"))
        .collect();
    names
        .iter()
        .find(|name| **name == "Symbols Nerd Font Mono")
        .or_else(|| names.iter().find(|name| name.ends_with("Mono")))
        .or(names.first())
        .map(|name| (*name).to_owned())
}

impl Fonts {
    pub fn new(size: f32) -> Self {
        let mut system = FontSystem::new();
        let metrics = Metrics::new(size, size * 1.25);
        let mut buffer = Buffer::new(&mut system, metrics);
        buffer.set_wrap(Wrap::None);
        let icons = icon_family(&system);
        let mut fonts = Self {
            icons,
            system,
            cache: SwashCache::new(),
            buffer,
            family: default_family(),
            glyphs: HashMap::new(),
            shelf: Shelf::default(),
            full: false,
            uploads: Vec::new(),
            cell: (1, 1),
        };
        fonts.set_size(size);
        fonts
    }

    pub fn set_size(&mut self, size: f32) {
        self.buffer.set_metrics(Metrics::new(size, size * 1.25));
        self.shape("M", false, false);
        let glyph = self
            .buffer
            .layout_runs()
            .next()
            .and_then(|run| run.glyphs.first().cloned());
        let mut width = size * 0.6;
        let mut height = size * 1.25;
        if let Some(glyph) = glyph {
            width = glyph.w;
            if let Some(font) = self.system.get_font(glyph.font_id, glyph.font_weight) {
                let metrics = font.as_swash().metrics(&[]).scale(size);
                height = metrics.ascent + metrics.descent + metrics.leading;
            }
        }
        self.cell = (width.round().max(1.0) as u32, height.ceil().max(1.0) as u32);
        self.buffer
            .set_metrics(Metrics::new(size, self.cell.1 as f32));
        self.clear();
    }

    fn clear(&mut self) {
        self.glyphs.clear();
        self.uploads.clear();
        self.shelf = Shelf::default();
        self.full = false;
    }

    pub fn take_full(&mut self) -> bool {
        let full = self.full;
        if full {
            self.clear();
        }
        full
    }

    fn shape(&mut self, text: &str, bold: bool, italic: bool) {
        let private = text
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}'));
        let family = match &self.icons {
            Some(icons) if private => icons,
            _ => &self.family,
        };
        let attrs = Attrs::new()
            .family(Family::Name(family))
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if italic { Style::Italic } else { Style::Normal });
        self.buffer.set_text(text, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.system, false);
    }

    pub fn glyph(&mut self, cell: &Cell) -> &[Sprite] {
        let key = Key {
            ch: cell.ch,
            combining: cell.combining.clone(),
            bold: cell.flags.contains(Flags::BOLD),
            italic: cell.flags.contains(Flags::ITALIC),
        };
        if !self.glyphs.contains_key(&key) {
            let sprites = self.rasterize(&key);
            self.glyphs.insert(key.clone(), sprites);
        }
        &self.glyphs[&key]
    }

    fn rasterize(&mut self, key: &Key) -> Vec<Sprite> {
        let mut text = String::from(key.ch);
        text.push_str(key.combining.as_deref().unwrap_or(""));
        self.shape(&text, key.bold, key.italic);
        let glyphs: Vec<_> = self
            .buffer
            .layout_runs()
            .flat_map(|run| {
                let line = run.line_y;
                run.glyphs.iter().map(move |g| g.physical((0.0, line), 1.0))
            })
            .collect();
        let mut sprites = Vec::new();
        for glyph in glyphs {
            let Some(image) = self
                .cache
                .get_image_uncached(&mut self.system, glyph.cache_key)
            else {
                continue;
            };
            let size = (image.placement.width, image.placement.height);
            if size.0 == 0 || size.1 == 0 {
                continue;
            }
            let Some(origin) = self.shelf.place(size.0, size.1) else {
                self.full = true;
                continue;
            };
            let colored = image.content == SwashContent::Color;
            let pixels = if image.content == SwashContent::Mask {
                image
                    .data
                    .iter()
                    .flat_map(|a| [255, 255, 255, *a])
                    .collect()
            } else {
                image.data
            };
            self.uploads.push(Upload {
                origin,
                size,
                pixels,
            });
            sprites.push(Sprite {
                offset: (
                    (glyph.x + image.placement.left) as f32,
                    (glyph.y - image.placement.top) as f32,
                ),
                size,
                source: origin,
                colored,
            });
        }
        sprites
    }
}
