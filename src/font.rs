use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight,
    Wrap, fontdb,
};
use unicode_width::UnicodeWidthChar;
use zestterm_vt::{Cell, Flags};

pub const ATLAS_SIZE: u32 = 2048;

const JOINERS: [char; 3] = ['\u{200d}', '\u{fe0e}', '\u{fe0f}'];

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
    combining: Box<str>,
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
    line_height: f32,
    icons: Option<Option<String>>,
    emoji: Option<Option<String>>,
    files: HashSet<PathBuf>,
    styles: HashSet<(String, bool, bool)>,
    everything: bool,
    glyphs: HashMap<Key, Vec<Sprite>>,
    absent: HashMap<char, bool>,
    substitutes: HashMap<char, Option<String>>,
    shelf: Shelf,
    full: bool,
    pub uploads: Vec<Upload>,
    pub cell: (u32, u32),
}

struct Match {
    path: PathBuf,
    family: String,
}

fn font_match(pattern: &str) -> Option<Match> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}\n%{family[0]}", "--", pattern])
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let (path, family) = text.split_once('\n')?;
    (!path.is_empty() && !family.is_empty()).then(|| Match {
        path: path.into(),
        family: family.to_owned(),
    })
}

fn escaped(family: &str) -> String {
    let mut out = String::with_capacity(family.len());
    for c in family.chars() {
        if matches!(c, '\\' | '-' | ':' | ',') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn icon_family(main: &str) -> Option<String> {
    let output = Command::new("fc-list")
        .args([":charset=e0b0", "family"])
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut names: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split(',').next())
        .filter(|name| name.contains("Nerd Font"))
        .collect();
    names.sort_unstable();
    let own = format!("{main} Mono");
    names
        .iter()
        .find(|name| **name == "Symbols Nerd Font Mono")
        .or_else(|| names.iter().find(|name| **name == own))
        .or_else(|| names.iter().find(|name| name.ends_with("Mono")))
        .or(names.first())
        .map(|name| (*name).to_owned())
}

fn is_icon(ch: char) -> bool {
    matches!(ch, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}')
}

fn is_emoji(ch: char) -> bool {
    matches!(ch, '\u{2300}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}') && ch.width() == Some(2)
}

impl Fonts {
    pub fn new(family: &str, size: f32, line_height: f32) -> Self {
        let locale = std::env::var("LANG")
            .ok()
            .and_then(|lang| Some(lang.split(['.', '@']).next()?.replace('_', "-")))
            .filter(|lang| lang.contains('-'))
            .unwrap_or_else(|| "en-US".into());
        let system = FontSystem::new_with_locale_and_db(locale, fontdb::Database::new());
        let metrics = Metrics::new(size, size * 1.25);
        let mut buffer = Buffer::new_empty(metrics);
        buffer.set_wrap(Wrap::None);
        let mut fonts = Self {
            icons: None,
            emoji: None,
            files: HashSet::new(),
            styles: HashSet::new(),
            everything: false,
            system,
            cache: SwashCache::new(),
            buffer,
            family: String::new(),
            line_height,
            glyphs: HashMap::new(),
            absent: HashMap::new(),
            substitutes: HashMap::new(),
            shelf: Shelf::default(),
            full: false,
            uploads: Vec::new(),
            cell: (1, 1),
        };
        fonts.configure(family, size, line_height);
        fonts
    }

    pub fn configure(&mut self, family: &str, size: f32, line_height: f32) {
        let chosen = std::env::var("ZESTTERM_FONT").ok();
        let wanted = match chosen {
            Some(chosen) if family.is_empty() => chosen,
            _ if family.is_empty() => "monospace".into(),
            _ => family.to_owned(),
        };
        self.family = self.load(&escaped(&wanted)).unwrap_or(wanted);
        if self.system.db().is_empty() {
            self.everything = true;
            self.system.db_mut().load_system_fonts();
        }
        self.icons = None;
        self.substitutes.clear();
        self.line_height = line_height;
        self.set_size(size);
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
        self.cell = (
            width.round().max(1.0) as u32,
            (height * self.line_height).ceil().max(1.0) as u32,
        );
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

    fn load(&mut self, pattern: &str) -> Option<String> {
        if self.everything {
            return None;
        }
        let Some(found) = font_match(pattern) else {
            self.everything = true;
            self.system.db_mut().load_system_fonts();
            return None;
        };
        if !self.files.contains(&found.path) {
            let _ = self.system.db_mut().load_font_file(&found.path);
            self.files.insert(found.path);
        }
        Some(found.family)
    }

    fn icons(&mut self) -> Option<String> {
        if self.icons.is_none() {
            self.icons = Some(icon_family(&self.family));
        }
        self.icons.clone().flatten()
    }

    fn emoji(&mut self) -> Option<String> {
        if self.emoji.is_none() {
            let family = self.load("emoji:color=true:charset=1f600");
            self.emoji = Some(family);
        }
        self.emoji.clone().flatten()
    }

    fn load_style(&mut self, family: &str, bold: bool, italic: bool) {
        let style = (family.to_owned(), bold, italic);
        if self.styles.contains(&style) {
            return;
        }
        let mut pattern = escaped(family);
        if bold {
            pattern.push_str(":bold");
        }
        if italic {
            pattern.push_str(":italic");
        }
        self.load(&pattern);
        self.styles.insert(style);
    }

    fn shape(&mut self, text: &str, bold: bool, italic: bool) {
        let first = text.chars().next().unwrap_or(' ');
        let special = if is_icon(first) {
            self.icons()
        } else if is_emoji(first) || text.contains('\u{fe0f}') {
            self.emoji()
        } else {
            self.substitutes.get(&first).cloned().flatten()
        };
        let family = special.unwrap_or_else(|| self.family.clone());
        self.load_style(&family, bold, italic);
        let attrs = Attrs::new()
            .family(Family::Name(&family))
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if italic { Style::Italic } else { Style::Normal });
        self.buffer.set_text(text, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.system, false);
    }

    pub fn glyph(&mut self, cell: &Cell) -> &[Sprite] {
        let key = Key {
            ch: cell.ch,
            combining: cell.combining().into(),
            bold: cell.flags.contains(Flags::BOLD),
            italic: cell.flags.contains(Flags::ITALIC),
        };
        if !self.glyphs.contains_key(&key) {
            let sprites = self.rasterize(&key);
            self.glyphs.insert(key.clone(), sprites);
        }
        &self.glyphs[&key]
    }

    fn known_text(&self, base: char, marks: &str) -> String {
        let absent = |ch: &char| self.absent.get(ch).copied().unwrap_or(false);
        if absent(&base) {
            return String::from(char::REPLACEMENT_CHARACTER);
        }
        std::iter::once(base)
            .chain(marks.chars().filter(|ch| !absent(ch)))
            .collect()
    }

    fn substitute(&mut self, ch: char) {
        let family = escaped(&self.family);
        let found = self.load(&format!(
            "{family}:outline=true:scalable=true:charset={:x}",
            u32::from(ch)
        ));
        self.substitutes.insert(ch, found);
    }

    fn uses_emoji_font(&self) -> bool {
        let Some(Some(emoji)) = &self.emoji else {
            return false;
        };
        self.buffer
            .layout_runs()
            .flat_map(|run| run.glyphs)
            .filter_map(|glyph| self.system.db().face(glyph.font_id))
            .any(|face| face.families.iter().any(|(name, _)| name == emoji))
    }

    fn lacks_glyph(&self) -> bool {
        self.buffer
            .layout_runs()
            .any(|run| run.glyphs.iter().any(|glyph| glyph.glyph_id == 0))
    }

    fn rasterize(&mut self, key: &Key) -> Vec<Sprite> {
        let marks = &*key.combining;
        self.shape(&self.known_text(key.ch, marks), key.bold, key.italic);
        if self.lacks_glyph() {
            for ch in std::iter::once(key.ch).chain(marks.chars()) {
                if !JOINERS.contains(&ch) && !self.absent.contains_key(&ch) {
                    self.shape(ch.encode_utf8(&mut [0; 4]), false, false);
                    if self.lacks_glyph() {
                        self.substitute(ch);
                        self.shape(ch.encode_utf8(&mut [0; 4]), false, false);
                    }
                    let absent = self.lacks_glyph();
                    self.absent.insert(ch, absent);
                }
            }
            self.shape(&self.known_text(key.ch, marks), key.bold, key.italic);
        }
        if !is_emoji(key.ch)
            && !marks.contains('\u{fe0f}')
            && !self.substitutes.contains_key(&key.ch)
            && self.uses_emoji_font()
        {
            self.substitute(key.ch);
            self.shape(&self.known_text(key.ch, marks), key.bold, key.italic);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_only_the_fonts_it_needs() {
        let mut fonts = Fonts::new("", 16.0, 1.0);
        assert!(fonts.cell.0 > 1 && fonts.cell.1 > fonts.cell.0);
        let mut cell = Cell::default();
        for ch in 'a'..='z' {
            cell.ch = ch;
            assert!(!fonts.glyph(&cell).is_empty());
        }
        assert_eq!(fonts.files.len(), 1);
        for ch in ['你', '好', '😀', '\u{10eeef}'] {
            cell.ch = ch;
            fonts.glyph(&cell);
        }
        assert!(fonts.files.len() <= 5);
        let plain = Command::new("fc-list")
            .args([":charset=23fa:outline=true:color=false", "family"])
            .output()
            .is_ok_and(|output| !output.stdout.is_empty());
        cell.ch = '⏺';
        let colored = fonts.glyph(&cell).iter().any(|sprite| sprite.colored);
        assert!(!(plain && colored));
    }
}
