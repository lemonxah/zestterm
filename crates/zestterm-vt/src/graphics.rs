use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use base64::Engine;
use base64::alphabet::STANDARD as ALPHABET;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use half::f16;
use image::ImageFormat;
use serde::{Deserialize, Serialize};

use crate::cell::{Cell, Color};
use crate::decode::{self, Decoded, MAX_BYTES, Medium, Transfer};
use crate::diacritics::DIACRITICS;
use crate::grid::Row;
use crate::motion::{DEFAULT_GAP, Motion, Playback};

const QUOTA: usize = 320 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 4096;
const MAX_FRAMES: usize = 10_000;
pub const PLACEHOLDER: char = '\u{10eeee}';
const UNREADABLE: &str = "EBADF:Failed to read image file";
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &ALPHABET,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

static SERIAL: AtomicU64 = AtomicU64::new(1);

fn fresh_serial() -> u64 {
    SERIAL.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Pixels {
    Srgb8(#[serde(with = "srgb8")] Arc<[u8]>),
    LinearF16(#[serde(with = "linear_f16")] Arc<[f16]>),
}

mod srgb8 {
    use std::sync::Arc;

    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(data: &Arc<[u8]>, to: S) -> Result<S::Ok, S::Error> {
        serde_bytes::serialize(&**data, to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Arc<[u8]>, D::Error> {
        serde_bytes::deserialize::<Vec<u8>, D>(from).map(Arc::from)
    }
}

mod linear_f16 {
    use std::sync::Arc;

    use half::f16;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(data: &Arc<[f16]>, to: S) -> Result<S::Ok, S::Error> {
        let bytes: Vec<u8> = data.iter().flat_map(|value| value.to_le_bytes()).collect();
        serde_bytes::serialize(&bytes, to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Arc<[f16]>, D::Error> {
        let bytes = serde_bytes::deserialize::<Vec<u8>, D>(from)?;
        let (pairs, _) = bytes.as_chunks::<2>();
        Ok(pairs.iter().map(|pair| f16::from_le_bytes(*pair)).collect())
    }
}

impl Pixels {
    fn bytes(&self) -> usize {
        match self {
            Self::Srgb8(data) => data.len(),
            Self::LinearF16(data) => data.len() * 2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImageView {
    pub serial: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
    pub target: [f32; 4],
    pub source: [f32; 4],
    pub z: i32,
}

impl ImageView {
    pub fn clip(&mut self, area: [f32; 4]) -> bool {
        let part = intersect(self.target, self.source, area);
        if let Some((target, source)) = part {
            (self.target, self.source) = (target, source);
        }
        part.is_some()
    }

    fn continues(&self, serial: u64, z: i32, target: [f32; 4], source: [f32; 4]) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        self.serial == serial
            && self.z == z
            && near(self.target[0] + self.target[2], target[0])
            && near(self.target[1], target[1])
            && near(self.target[3], target[3])
            && near(self.source[0] + self.source[2], source[0])
            && near(self.source[1], source[1])
            && near(self.source[3], source[3])
    }
}

#[derive(Serialize, Deserialize)]
struct Frame {
    serial: u64,
    gap: u32,
    pixels: Pixels,
}

impl Frame {
    fn new(pixels: Pixels, gap: u32) -> Self {
        Self {
            serial: fresh_serial(),
            gap,
            pixels,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Image {
    serial: u64,
    id: u32,
    number: u32,
    width: u32,
    height: u32,
    frames: Vec<Frame>,
    motion: Motion,
}

impl Image {
    fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.pixels.bytes()).sum()
    }

    fn shown(&self) -> Option<&Frame> {
        self.frames.get(self.motion.current())
    }

    fn frame(&self, number: u32) -> Option<usize> {
        let index = (number as usize).checked_sub(1)?;
        (index < self.frames.len()).then_some(index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fit {
    Contain,
    Cover,
    Fill,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Placement {
    serial: u64,
    id: u32,
    line: i64,
    col: usize,
    size: (f32, f32),
    offset: (f32, f32),
    source: [f32; 4],
    fit: Fit,
    z: i32,
    floating: bool,
    fragile: bool,
}

impl Placement {
    fn cols(&self) -> usize {
        ((self.offset.0 + self.size.0 - 0.01).ceil() as usize).max(1)
    }

    fn rows(&self) -> usize {
        ((self.offset.1 + self.size.1 - 0.01).ceil() as usize).max(1)
    }

    fn last_line(&self) -> i64 {
        self.line + self.rows() as i64 - 1
    }

    fn fitted(&self, cell: (f32, f32)) -> ([f32; 4], [f32; 4]) {
        let (width, height) = (self.size.0 * cell.0, self.size.1 * cell.1);
        let [sx, sy, sw, sh] = self.source;
        match self.fit {
            Fit::Fill => ([0.0, 0.0, width, height], self.source),
            Fit::Contain => {
                let scale = (width / sw).min(height / sh);
                let (w, h) = (sw * scale, sh * scale);
                ([(width - w) / 2.0, (height - h) / 2.0, w, h], self.source)
            }
            Fit::Cover => {
                let scale = (width / sw).max(height / sh);
                let (w, h) = (width / scale, height / scale);
                let source = [sx + (sw - w) / 2.0, sy + (sh - h) / 2.0, w, h];
                ([0.0, 0.0, width, height], source)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct Cursor {
    pub line: i64,
    pub col: usize,
    pub top: i64,
    pub rows: usize,
    pub cols: usize,
    pub cell: (f32, f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Advance {
    pub cols: usize,
    pub rows: usize,
}

#[derive(Default)]
pub struct Outcome {
    pub reply: Option<String>,
    pub advance: Option<Advance>,
}

#[derive(Serialize, Deserialize)]
struct Upload {
    command: Command,
    #[serde(with = "serde_bytes")]
    data: Vec<u8>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Graphics {
    images: Vec<Image>,
    placements: Vec<Placement>,
    kitty: Option<Upload>,
    zest: Option<(HashMap<String, String>, Vec<u8>)>,
    file: Option<(String, Vec<u8>)>,
    next: u32,
    pub fragile: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Command {
    values: HashMap<u8, i64>,
    action: u8,
    medium: u8,
    compression: u8,
    delete: u8,
}

impl Command {
    fn parse(text: &str) -> Self {
        let mut command = Self::default();
        for pair in text.split(',') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let (&[key], Some(first)) = (key.as_bytes(), value.bytes().next()) else {
                continue;
            };
            match key {
                b'a' => command.action = first,
                b't' => command.medium = first,
                b'o' => command.compression = first,
                b'd' => command.delete = first,
                b'e' => {
                    command.values.insert(key, i64::from(first));
                }
                _ => {
                    if let Ok(number) = value.parse() {
                        command.values.insert(key, number);
                    }
                }
            }
        }
        command
    }

    fn get(&self, key: u8) -> i64 {
        self.values.get(&key).copied().unwrap_or(0)
    }

    fn number(&self, key: u8) -> u32 {
        u32::try_from(self.get(key)).unwrap_or(0)
    }
}

fn color_number(color: Color) -> u32 {
    match color {
        Color::Default => 0,
        Color::Indexed(index) => u32::from(index),
        Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Tile {
    image: u32,
    placement: u32,
    high: u32,
    row: u32,
    col: u32,
}

fn tile(cell: &Cell, previous: Option<Tile>) -> Option<Tile> {
    if cell.ch != PLACEHOLDER {
        return None;
    }
    let mut marks = cell
        .combining()
        .chars()
        .map(|c| DIACRITICS.iter().position(|d| *d == u32::from(c)));
    let mut mark = || marks.next().flatten().map(|v| v as u32);
    let (row, col, high) = (mark(), mark(), mark());
    let (image, placement) = (color_number(cell.fg), color_number(cell.underline()));
    let left = previous.filter(|p| p.image == image && p.placement == placement);
    let follows = left.filter(|p| row.is_none_or(|r| r == p.row));
    let col = col.or(follows.map(|p| p.col + 1)).unwrap_or(0);
    Some(Tile {
        image,
        placement,
        high: high
            .or(follows.filter(|p| p.col + 1 == col).map(|p| p.high))
            .unwrap_or(0),
        row: row.or(left.map(|p| p.row)).unwrap_or(0),
        col,
    })
}

fn intersect(target: [f32; 4], source: [f32; 4], clip: [f32; 4]) -> Option<([f32; 4], [f32; 4])> {
    let left = target[0].max(clip[0]);
    let top = target[1].max(clip[1]);
    let right = (target[0] + target[2]).min(clip[0] + clip[2]);
    let bottom = (target[1] + target[3]).min(clip[1] + clip[3]);
    if right <= left || bottom <= top {
        return None;
    }
    let (sx, sy) = (source[2] / target[2], source[3] / target[3]);
    Some((
        [left, top, right - left, bottom - top],
        [
            source[0] + (left - target[0]) * sx,
            source[1] + (top - target[1]) * sy,
            (right - left) * sx,
            (bottom - top) * sy,
        ],
    ))
}

impl Graphics {
    pub fn is_empty(&self) -> bool {
        self.placements.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn renumber(&mut self) {
        let fresh: HashMap<u64, u64> = self
            .images
            .iter()
            .map(|image| (image.serial, fresh_serial()))
            .collect();
        for image in &mut self.images {
            image.serial = fresh[&image.serial];
            for frame in &mut image.frames {
                frame.serial = fresh_serial();
            }
        }
        self.placements
            .retain_mut(|placement| match fresh.get(&placement.serial) {
                Some(serial) => {
                    placement.serial = *serial;
                    true
                }
                None => false,
            });
    }

    fn store(&mut self, id: u32, number: u32, decoded: Decoded) -> u64 {
        if id != 0 {
            let old: Vec<u64> = self
                .images
                .iter()
                .filter(|i| i.id == id)
                .map(|i| i.serial)
                .collect();
            self.placements.retain(|p| !old.contains(&p.serial));
            self.images.retain(|i| i.id != id);
        }
        let size = decoded.frames.iter().map(|(p, _)| p.bytes()).sum();
        self.make_room(size, None);
        let serial = fresh_serial();
        let motion = if decoded.frames.len() > 1 {
            Motion::running(decoded.plays)
        } else {
            Motion::default()
        };
        let frames = decoded.frames.into_iter();
        self.images.push(Image {
            serial,
            id,
            number,
            width: decoded.width,
            height: decoded.height,
            frames: frames.map(|(p, gap)| Frame::new(p, gap)).collect(),
            motion,
        });
        serial
    }

    fn make_room(&mut self, size: usize, growing: Option<u64>) -> bool {
        let mut total = size + self.images.iter().map(Image::bytes).sum::<usize>();
        while total > QUOTA {
            let unused = self.images.iter().position(|i| {
                Some(i.serial) != growing && !self.placements.iter().any(|p| p.serial == i.serial)
            });
            let oldest = (growing.is_none() && !self.images.is_empty()).then_some(0);
            let Some(index) = unused.or(oldest) else {
                return false;
            };
            let removed = self.images.remove(index);
            self.placements.retain(|p| p.serial != removed.serial);
            total -= removed.bytes();
        }
        true
    }

    fn free_id(&mut self) -> u32 {
        loop {
            self.next = self.next.wrapping_add(1).max(1);
            let id = self.next | 0x4000_0000;
            if !self.images.iter().any(|i| i.id == id) {
                return id;
            }
        }
    }

    fn put(&mut self, placement: Placement) {
        if placement.id != 0 {
            self.placements
                .retain(|p| p.serial != placement.serial || p.id != placement.id);
        }
        if self.placements.len() >= MAX_PLACEMENTS {
            self.placements.remove(0);
        }
        self.placements.push(placement);
        self.sweep();
    }

    fn sweep(&mut self) {
        let placements = &self.placements;
        self.images
            .retain(|i| i.id != 0 || placements.iter().any(|p| p.serial == i.serial));
    }

    fn remove(&mut self, free: bool, matches: impl Fn(&Placement) -> bool) {
        let mut touched = Vec::new();
        self.placements.retain(|p| {
            let hit = matches(p);
            if hit {
                touched.push(p.serial);
            }
            !hit
        });
        if free {
            self.free_unused(&touched);
        }
        self.sweep();
    }

    fn free_unused(&mut self, serials: &[u64]) {
        let placements = &self.placements;
        self.images.retain(|i| {
            !serials.contains(&i.serial) || placements.iter().any(|p| p.serial == i.serial)
        });
    }

    pub fn clear_screen(&mut self, top: i64) {
        self.remove(false, |p| !p.floating && p.last_line() >= top);
    }

    pub fn overwrite(&mut self, line: i64, start: usize, end: usize) {
        self.remove(false, |p| {
            p.fragile
                && (p.line..=p.last_line()).contains(&line)
                && p.col < end
                && start < p.col + p.cols()
        });
        self.fragile = self.placements.iter().any(|p| p.fragile);
    }

    pub fn forget_before(&mut self, line: i64) {
        if self
            .placements
            .iter()
            .any(|p| !p.floating && p.last_line() < line)
        {
            self.remove(false, |p| !p.floating && p.last_line() < line);
        }
    }

    pub fn scrolled_up(
        &mut self,
        base: i64,
        region: (usize, usize),
        rows: usize,
        count: usize,
        kept: bool,
    ) {
        let (top, bottom) = (base + region.0 as i64, base + region.1 as i64);
        let count = count.min(region.1 + 1 - region.0) as i64;
        let full = region == (0, rows - 1);
        self.placements.retain_mut(|p| {
            if p.floating {
                return true;
            }
            let last = p.last_line();
            if kept {
                if p.line > bottom {
                    p.line += count;
                }
                return true;
            }
            if full || (p.line >= top && last <= bottom) {
                p.line -= count;
                return if full {
                    last - count >= top
                } else {
                    p.line >= top
                };
            }
            true
        });
    }

    pub fn scrolled_down(&mut self, base: i64, region: (usize, usize), count: usize) {
        let (top, bottom) = (base + region.0 as i64, base + region.1 as i64);
        let count = count.min(region.1 + 1 - region.0) as i64;
        self.placements.retain_mut(|p| {
            if p.floating || p.line < top || p.line > bottom {
                return true;
            }
            p.line += count;
            p.line <= bottom
        });
    }

    pub fn moved(&mut self, map: impl Fn(i64) -> i64) {
        for placement in self.placements.iter_mut().filter(|p| !p.floating) {
            placement.line = map(placement.line);
        }
    }

    pub fn views<'a>(
        &self,
        rows: impl Iterator<Item = &'a Row>,
        top: i64,
        size: (usize, usize),
        cell: (f32, f32),
    ) -> Vec<ImageView> {
        if self.placements.is_empty() {
            return Vec::new();
        }
        let mut views: Vec<(u64, ImageView)> = Vec::new();
        let screen = [0.0, 0.0, size.0 as f32 * cell.0, size.1 as f32 * cell.1];
        let mut add = |image: &Image, z: i32, part: Option<([f32; 4], [f32; 4])>| {
            let (Some((target, source)), Some(frame)) = (part, image.shown()) else {
                return;
            };
            if let Some((_, last)) = views.last_mut()
                && last.continues(frame.serial, z, target, source)
            {
                last.target[2] += target[2];
                last.source[2] += source[2];
                return;
            }
            let view = ImageView {
                serial: frame.serial,
                width: image.width,
                height: image.height,
                pixels: frame.pixels.clone(),
                target,
                source,
                z,
            };
            views.push((image.serial, view));
        };
        let mut floating = false;
        for placement in &self.placements {
            if placement.floating {
                floating = true;
                continue;
            }
            let Some(image) = self.images.iter().find(|i| i.serial == placement.serial) else {
                continue;
            };
            let (mut target, source) = placement.fitted(cell);
            target[0] += (placement.col as f32 + placement.offset.0) * cell.0;
            target[1] += ((placement.line - top) as f32 + placement.offset.1) * cell.1;
            add(image, placement.z, intersect(target, source, screen));
        }
        if floating {
            for (r, row) in rows.enumerate() {
                let mut previous = None;
                for (c, cell_at) in row.cells.iter().enumerate() {
                    previous = tile(cell_at, previous);
                    let Some(tile) = previous else { continue };
                    let id = tile.image | tile.high << 24;
                    let Some(image) = self.images.iter().rev().find(|i| i.id == id) else {
                        continue;
                    };
                    let Some(placement) = self.placements.iter().find(|p| {
                        p.floating
                            && p.serial == image.serial
                            && (tile.placement == 0 || p.id == tile.placement)
                    }) else {
                        continue;
                    };
                    let (target, source) = placement.fitted(cell);
                    let (x, y) = (tile.col as f32 * cell.0, tile.row as f32 * cell.1);
                    let part = intersect(target, source, [x, y, cell.0, cell.1]).map(
                        |(mut target, source)| {
                            target[0] += c as f32 * cell.0 - x;
                            target[1] += r as f32 * cell.1 - y;
                            (target, source)
                        },
                    );
                    add(image, placement.z, part);
                }
            }
        }
        views.sort_by_key(|(image, view)| (view.z, *image));
        views.into_iter().map(|(_, view)| view).collect()
    }

    pub fn moves(&self) -> bool {
        self.images.iter().any(|image| image.frames.len() > 1)
    }

    pub fn animate(&mut self, visible: &[u64], now: Instant) -> Option<Instant> {
        self.images
            .iter_mut()
            .filter(|image| image.frames.len() > 1)
            .filter(|image| image.shown().is_some_and(|f| visible.contains(&f.serial)))
            .filter_map(|image| {
                let gaps: Vec<u32> = image.frames.iter().map(|f| f.gap).collect();
                image.motion.advance(&gaps, now)
            })
            .min()
    }

    pub fn kitty(&mut self, data: &[u8], cursor: Cursor) -> Outcome {
        let split = data.iter().position(|b| *b == b';').unwrap_or(data.len());
        let command = Command::parse(&String::from_utf8_lossy(&data[..split]));
        let payload = data.get(split + 1..).unwrap_or(&[]);
        if command.action == b'd' {
            self.kitty = None;
            self.delete(&command, cursor);
            return Outcome::default();
        }
        if command.action == b'q' && command.get(b'e') != 0 {
            return supported(&command);
        }
        let decoded = BASE64.decode(payload);
        let mut upload = match self.kitty.take() {
            Some(mut upload) => {
                upload.command.values.insert(b'm', command.get(b'm'));
                if let Some(quiet) = command.values.get(&b'q') {
                    upload.command.values.insert(b'q', *quiet);
                }
                upload
            }
            None => Upload {
                command,
                data: Vec::new(),
            },
        };
        let result = match decoded {
            Ok(bytes) if upload.data.len() + bytes.len() <= MAX_BYTES => {
                upload.data.extend(bytes);
                if upload.command.get(b'm') == 1 {
                    self.kitty = Some(upload);
                    return Outcome::default();
                }
                let Upload { mut command, data } = upload;
                let result = self.run_kitty(&mut command, data, cursor);
                return kitty_reply(&command, result);
            }
            Ok(_) => Err("EFBIG:image too large"),
            Err(_) => Err("EINVAL:bad base64 data"),
        };
        kitty_reply(&upload.command, result)
    }

    fn find(&self, command: &Command) -> Option<&Image> {
        self.find_index(command).map(|index| &self.images[index])
    }

    fn find_index(&self, command: &Command) -> Option<usize> {
        let (id, number) = (command.number(b'i'), command.number(b'I'));
        self.images.iter().rposition(|image| {
            if id != 0 {
                image.id == id
            } else {
                number != 0 && image.number == number
            }
        })
    }

    fn load_frame(&mut self, command: &mut Command, data: Vec<u8>) -> Result<(), &'static str> {
        let index = self.find_index(command).ok_or("ENOENT:no such image")?;
        let decoded = load_kitty(command, data)?;
        let image = &self.images[index];
        let (width, height) = (image.width, image.height);
        if decoded.width > width || decoded.height > height {
            return Err(match (command.get(b'f'), command.medium) {
                (100, b'f' | b't' | b's') => UNREADABLE,
                _ => "EINVAL:the frame is larger than the image",
            });
        }
        let Some((Pixels::Srgb8(over), _)) = decoded.frames.into_iter().next() else {
            return Err("EINVAL:bad image data");
        };
        let edited = image.frame(command.number(b'r'));
        let number = edited.unwrap_or(image.frames.len()) + 1;
        command.values.insert(b'r', number as i64);
        let base = match (edited, command.number(b'c')) {
            (Some(index), _) => Some(index),
            (None, 0) => None,
            (None, base) => Some(image.frame(base).ok_or("EINVAL:no such frame")?),
        };
        let size = width as usize * height as usize * 4;
        let (serial, full) = (image.serial, image.frames.len() >= MAX_FRAMES);
        if edited.is_none() && (full || !self.make_room(size, Some(serial))) {
            return Err("ENOSPC:no room for more frames");
        }
        let image = self.images.iter_mut().find(|i| i.serial == serial);
        let image = image.ok_or("ENOENT:no such image")?;
        let mut canvas: Arc<[u8]> = match base {
            Some(index) => match &image.frames[index].pixels {
                Pixels::Srgb8(pixels) => pixels.clone(),
                Pixels::LinearF16(_) => return Err("EINVAL:only 8 bit images can move"),
            },
            None => {
                let color = command.number(b'Y').to_be_bytes();
                color.into_iter().cycle().take(size).collect()
            }
        };
        let stamp = Stamp {
            from: (0, 0),
            to: (command.number(b'x') as usize, command.number(b'y') as usize),
            size: (decoded.width as usize, decoded.height as usize),
            replace: command.get(b'X') == 1,
        };
        stamp.press(
            Arc::make_mut(&mut canvas),
            width as usize,
            &over,
            decoded.width as usize,
        );
        let gap = gap(command.get(b'z'));
        match edited {
            Some(index) => {
                let gap = gap.unwrap_or(image.frames[index].gap);
                image.frames[index] = Frame::new(Pixels::Srgb8(canvas), gap);
            }
            None => {
                let gap = gap.unwrap_or(DEFAULT_GAP);
                image.frames.push(Frame::new(Pixels::Srgb8(canvas), gap));
            }
        }
        Ok(())
    }

    fn control(&mut self, command: &Command) -> Result<(), &'static str> {
        let index = self.find_index(command).ok_or("ENOENT:no such image")?;
        let image = &mut self.images[index];
        if let (Some(frame), Some(gap)) =
            (image.frame(command.number(b'r')), gap(command.get(b'z')))
        {
            image.frames[frame].gap = gap;
        }
        if let Some(frame) = image.frame(command.number(b'c')) {
            image.motion.show(frame);
        }
        match command.get(b's') {
            1 => image.motion.set_playback(Playback::Stopped),
            2 => image.motion.set_playback(Playback::Waiting),
            3 => image.motion.set_playback(Playback::Running),
            _ => {}
        }
        if let Some(plays) = command.number(b'v').checked_sub(1) {
            image.motion.set_plays(plays);
        }
        Ok(())
    }

    fn compose(&mut self, command: &Command) -> Result<(), &'static str> {
        let index = self.find_index(command).ok_or("ENOENT:no such image")?;
        let image = &mut self.images[index];
        let from = image.frame(command.number(b'r'));
        let from = from.ok_or("ENOENT:no such source frame")?;
        let to = image.frame(command.number(b'c'));
        let to = to.ok_or("ENOENT:no such destination frame")?;
        let (width, height) = (image.width as usize, image.height as usize);
        let [x, y, w, h, left, top] = b"xywhXY".map(|key| command.number(key) as usize);
        let stamp = Stamp {
            from: (left, top),
            to: (x, y),
            size: (
                if w == 0 { width } else { w },
                if h == 0 { height } else { h },
            ),
            replace: command.get(b'C') == 1,
        };
        if !stamp.fits(stamp.to, (width, height)) {
            return Err("EINVAL:the destination rectangle is out of bounds");
        }
        if !stamp.fits(stamp.from, (width, height)) {
            return Err("EINVAL:the source rectangle is out of bounds");
        }
        if from == to && x.abs_diff(left) < stamp.size.0 && y.abs_diff(top) < stamp.size.1 {
            return Err("EINVAL:the rectangles overlap in the same frame");
        }
        let (Pixels::Srgb8(over), Pixels::Srgb8(under)) =
            (&image.frames[from].pixels, &image.frames[to].pixels)
        else {
            return Err("EINVAL:only 8 bit images can move");
        };
        let (over, mut canvas) = (over.clone(), under.clone());
        stamp.press(Arc::make_mut(&mut canvas), width, &over, width);
        image.frames[to] = Frame::new(Pixels::Srgb8(canvas), image.frames[to].gap);
        Ok(())
    }

    fn delete_frame(&mut self, command: &Command, free: bool) {
        let Some(index) = self.find_index(command) else {
            return;
        };
        let image = &mut self.images[index];
        if image.frames.len() > 1 {
            let number = command.number(b'r').max(1) as usize;
            let frame = number.min(image.frames.len()) - 1;
            image.frames.remove(frame);
            image.motion.removed(frame, image.frames.len());
        } else if free {
            let removed = self.images.remove(index);
            self.placements.retain(|p| p.serial != removed.serial);
        }
    }

    fn run_kitty(
        &mut self,
        command: &mut Command,
        data: Vec<u8>,
        cursor: Cursor,
    ) -> Result<Option<Advance>, &'static str> {
        let (id, number) = (command.number(b'i'), command.number(b'I'));
        if id != 0 && number != 0 {
            return Err("EINVAL:both i and I given");
        }
        let action = command.action;
        if command.values.contains_key(&b'e') {
            return Err("EINVAL:unsupported query");
        }
        match action {
            b'f' => return self.load_frame(command, data).map(|()| None),
            b'c' => return self.compose(command).map(|()| None),
            b'a' => {
                let quiet = command.get(b'q').max(1);
                command.values.insert(b'q', quiet);
                return self.control(command).map(|()| None);
            }
            _ => {}
        }
        let serial = match action {
            0 | b't' | b'T' | b'q' => {
                let decoded = load_kitty(command, data)?;
                if action == b'q' {
                    return Ok(None);
                }
                let mut id = id;
                if number != 0 {
                    id = self.free_id();
                    command.values.insert(b'i', i64::from(id));
                }
                let serial = self.store(id, number, decoded);
                if action != b'T' {
                    self.sweep();
                    return Ok(None);
                }
                serial
            }
            b'p' => {
                let image = self.find(command).ok_or("ENOENT:no such image")?;
                let (serial, id) = (image.serial, image.id);
                command.values.insert(b'i', i64::from(id));
                serial
            }
            _ => return Err("EINVAL:unsupported action"),
        };
        if command.get(b'P') != 0 {
            return Err("EINVAL:relative placements are not supported");
        }
        let image = self
            .images
            .iter()
            .find(|i| i.serial == serial)
            .ok_or("ENOENT:no such image")?;
        let crop = b"xywh".map(|key| command.number(key) as f32);
        let source = crop_source(image, crop).ok_or("EINVAL:empty source area")?;
        let cell = cursor.cell;
        let ratio = source[3] / source[2];
        let (cols, rows) = (
            command.number(b'c').min(10_000) as f32,
            command.number(b'r').min(10_000) as f32,
        );
        let size = match (cols > 0.0, rows > 0.0) {
            (true, true) => (cols, rows),
            (true, false) => (cols, cols * cell.0 * ratio / cell.1),
            (false, true) => (rows * cell.1 / ratio / cell.0, rows),
            _ => (source[2] / cell.0, source[3] / cell.1),
        };
        let floating = command.get(b'U') == 1;
        let placement = Placement {
            serial,
            id: command.number(b'p'),
            line: cursor.line,
            col: cursor.col,
            size,
            offset: (
                (command.number(b'X') as f32 / cell.0).min(1.0),
                (command.number(b'Y') as f32 / cell.1).min(1.0),
            ),
            source,
            fit: Fit::Contain,
            z: command.get(b'z').clamp(i32::MIN.into(), i32::MAX.into()) as i32,
            floating,
            fragile: false,
        };
        let advance = Advance {
            cols: placement.size.0.ceil() as usize,
            rows: placement.size.1.ceil() as usize,
        };
        self.put(placement);
        Ok((!floating && command.get(b'C') != 1).then_some(advance))
    }

    fn delete(&mut self, command: &Command, cursor: Cursor) {
        let mode = if command.delete == 0 {
            b'a'
        } else {
            command.delete
        };
        let free = mode.is_ascii_uppercase();
        let (x, y) = (command.get(b'x'), command.get(b'y'));
        let z = command.get(b'z');
        let covers = |p: &Placement, col: i64, line: i64| {
            let first = p.col as i64;
            (first..first + p.cols() as i64).contains(&col)
                && (p.line..=p.last_line()).contains(&line)
        };
        let line = cursor.top + y - 1;
        match mode.to_ascii_lowercase() {
            b'f' => self.delete_frame(command, free),
            b'a' => self.remove(free, |p| !p.floating && p.last_line() >= cursor.top),
            b'i' | b'n' | b'r' => {
                let id = command.number(b'i');
                let serials: Vec<u64> = match mode.to_ascii_lowercase() {
                    b'i' => self
                        .images
                        .iter()
                        .filter(|i| id != 0 && i.id == id)
                        .collect(),
                    b'n' => {
                        let number = command.number(b'I');
                        let newest = self
                            .images
                            .iter()
                            .rfind(|i| number != 0 && i.number == number);
                        newest.into_iter().collect::<Vec<_>>()
                    }
                    _ => self
                        .images
                        .iter()
                        .filter(|i| i.id != 0 && (x..=y).contains(&i64::from(i.id)))
                        .collect(),
                }
                .into_iter()
                .map(|i| i.serial)
                .collect();
                let id = command.number(b'p');
                self.remove(false, |p| {
                    serials.contains(&p.serial) && (id == 0 || p.id == id)
                });
                if free {
                    self.free_unused(&serials);
                }
            }
            b'c' => self.remove(free, |p| {
                !p.floating && covers(p, cursor.col as i64, cursor.line)
            }),
            b'p' => self.remove(free, |p| !p.floating && covers(p, x - 1, line)),
            b'q' => self.remove(free, |p| {
                !p.floating && i64::from(p.z) == z && covers(p, x - 1, line)
            }),
            b'x' => self.remove(free, |p| {
                !p.floating && p.last_line() >= cursor.top && covers(p, x - 1, p.line)
            }),
            b'y' => self.remove(free, |p| !p.floating && covers(p, p.col as i64, line)),
            b'z' => self.remove(free, |p| {
                !p.floating && i64::from(p.z) == z && p.last_line() >= cursor.top
            }),
            _ => {}
        }
    }

    pub fn sixel(&mut self, data: &[u8], cursor: Cursor) -> Option<Advance> {
        let decoded = decode::sixel(data).ok()?;
        let size = (
            decoded.width as f32 / cursor.cell.0,
            decoded.height as f32 / cursor.cell.1,
        );
        self.show(decoded, size, Fit::Fill, cursor)
    }

    fn show(
        &mut self,
        decoded: Decoded,
        size: (f32, f32),
        fit: Fit,
        cursor: Cursor,
    ) -> Option<Advance> {
        let source = [0.0, 0.0, decoded.width as f32, decoded.height as f32];
        let (right, bottom) = (
            cursor.col + size.0.ceil() as usize,
            cursor.line + size.1.ceil() as i64,
        );
        self.remove(false, |p| {
            p.fragile
                && p.line >= cursor.line
                && p.col >= cursor.col
                && p.col + p.cols() <= right
                && p.last_line() < bottom
        });
        let serial = self.store(0, 0, decoded);
        self.put(Placement {
            serial,
            id: 0,
            line: cursor.line,
            col: cursor.col,
            size,
            offset: (0.0, 0.0),
            source,
            fit,
            z: 0,
            floating: false,
            fragile: true,
        });
        self.fragile = true;
        Some(Advance {
            cols: size.0.ceil() as usize,
            rows: size.1.ceil() as usize,
        })
    }

    pub fn iterm(&mut self, value: &str, cursor: Cursor) -> Option<Advance> {
        if let Some(options) = value.strip_prefix("MultipartFile=") {
            self.file = Some((options.to_owned(), Vec::new()));
            return None;
        }
        if let Some(part) = value.strip_prefix("FilePart=") {
            let (options, mut data) = self.file.take()?;
            let bytes = BASE64.decode(part).ok()?;
            if data.len() + bytes.len() <= MAX_BYTES {
                data.extend(bytes);
                self.file = Some((options, data));
            }
            return None;
        }
        if value == "FileEnd" {
            let (options, data) = self.file.take()?;
            return self.iterm_image(&options, &data, cursor);
        }
        let (options, payload) = value.strip_prefix("File=")?.split_once(':')?;
        let data = BASE64.decode(payload.trim_end()).ok()?;
        self.iterm_image(options, &data, cursor)
    }

    fn iterm_image(&mut self, options: &str, data: &[u8], cursor: Cursor) -> Option<Advance> {
        let options: HashMap<&str, &str> = options
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .collect();
        if options.get("inline") != Some(&"1") {
            return None;
        }
        let decoded = decode::animated(data, QUOTA).ok()?;
        let length = |key: &str, cell: f32, total: usize| {
            let text = options.get(key).copied().unwrap_or("auto");
            let number = |text: &str| text.parse::<f32>().ok().filter(|n| *n > 0.0);
            if let Some(pixels) = text.strip_suffix("px") {
                number(pixels).map(|n| n / cell)
            } else if let Some(percent) = text.strip_suffix('%') {
                number(percent).map(|n| n * total as f32 / 100.0)
            } else {
                number(text)
            }
            .map(|n| n.min(10_000.0))
        };
        let width = length("width", cursor.cell.0, cursor.cols);
        let height = length("height", cursor.cell.1, cursor.rows);
        let size = automatic_size((width, height), (decoded.width, decoded.height), cursor);
        let fit = if options.get("preserveAspectRatio") == Some(&"0") {
            Fit::Fill
        } else {
            Fit::Contain
        };
        let advance = self.show(decoded, size, fit, cursor);
        advance.filter(|_| options.get("doNotMoveCursor") != Some(&"1"))
    }

    pub fn zest(&mut self, data: &[u8], cursor: Cursor) -> Outcome {
        let split = data.iter().position(|b| *b == b';').unwrap_or(data.len());
        let options: HashMap<String, String> = String::from_utf8_lossy(&data[..split])
            .split(',')
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
            .collect();
        let more = options.get("more").is_some_and(|v| v == "1");
        let decoded = BASE64.decode(data.get(split + 1..).unwrap_or(&[]));
        let (options, mut data) = match self.zest.take() {
            Some(upload) if !options.contains_key("op") => upload,
            _ => (options, Vec::new()),
        };
        let result = match decoded {
            Ok(bytes) if data.len() + bytes.len() <= MAX_BYTES => {
                data.extend(bytes);
                if more {
                    self.zest = Some((options, data));
                    return Outcome::default();
                }
                self.run_zest(&options, data, cursor)
            }
            Ok(_) => Err("image too large"),
            Err(_) => Err("bad base64 data"),
        };
        let quiet = options.get("quiet").map_or("none", String::as_str);
        let id = options.get("id").map_or("0", String::as_str);
        let id: u32 = id.parse().unwrap_or(0);
        let wanted = id != 0 || options.get("op").is_some_and(|op| op == "query");
        let (reply, advance) = match result {
            Ok((details, advance)) => (
                (wanted && quiet != "ok" && quiet != "all")
                    .then(|| format!("\x1b_Zid={id},status=ok{details}\x1b\\")),
                advance,
            ),
            Err(error) => (
                (wanted && quiet != "all")
                    .then(|| format!("\x1b_Zid={id},status=error;{error}\x1b\\")),
                None,
            ),
        };
        Outcome { reply, advance }
    }

    fn run_zest(
        &mut self,
        options: &HashMap<String, String>,
        data: Vec<u8>,
        cursor: Cursor,
    ) -> Result<(String, Option<Advance>), &'static str> {
        let text = |key: &str| options.get(key).map_or("", String::as_str);
        let number = |key: &str| -> Result<f32, &'static str> {
            match text(key) {
                "" => Ok(0.0),
                value => value
                    .parse::<f32>()
                    .ok()
                    .filter(|v| (0.0..=1_000_000.0).contains(v))
                    .ok_or("bad number"),
            }
        };
        let identifier = |key: &str| match text(key) {
            "" => Ok(0),
            value => value.parse::<u32>().map_err(|_| "bad id"),
        };
        let (id, place) = (identifier("id")?, identifier("place")?);
        let op = text("op");
        match op {
            "query" => {
                let (w, h) = cursor.cell;
                let details = format!(
                    ",version=1,cell={}x{},formats=png+jpeg+gif+webp+bmp+rgb8+rgba8+rgba16+rgba16f,animated=png+gif+webp,colors=srgb+linear+pq",
                    w.round(),
                    h.round()
                );
                return Ok((details, None));
            }
            "delete" => {
                let serials: Vec<u64> = self
                    .images
                    .iter()
                    .filter(|i| id == 0 || i.id == id)
                    .map(|i| i.serial)
                    .collect();
                self.remove(false, |p| {
                    serials.contains(&p.serial) && (place == 0 || p.id == place)
                });
                if place == 0 {
                    self.images.retain(|i| !serials.contains(&i.serial));
                }
                return Ok((String::new(), None));
            }
            "show" | "store" | "place" => {}
            _ => return Err("unknown op"),
        }
        let serial = if op == "place" {
            let image = self.images.iter().find(|i| id != 0 && i.id == id);
            image.ok_or("no such image")?.serial
        } else {
            let decoded = load_zest(options, data)?;
            let serial = self.store(id, 0, decoded);
            if op == "store" {
                self.sweep();
                return Ok((String::new(), None));
            }
            serial
        };
        let image = self
            .images
            .iter()
            .find(|i| i.serial == serial)
            .ok_or("no such image")?;
        let mut crop = [0.0; 4];
        if !text("crop").is_empty() {
            let parts: Vec<f32> = text("crop").split('+').flat_map(str::parse).collect();
            crop = parts.try_into().map_err(|_| "bad crop")?;
        }
        let source = crop_source(image, crop).ok_or("empty crop")?;
        let some = |value: f32| (value > 0.0).then_some(value.min(10_000.0));
        let wanted = (some(number("cols")?), some(number("rows")?));
        let size = automatic_size(wanted, (source[2] as u32, source[3] as u32), cursor);
        let fit = match text("fit") {
            "" | "contain" => Fit::Contain,
            "cover" => Fit::Cover,
            "fill" => Fit::Fill,
            _ => return Err("unknown fit"),
        };
        let z = match text("layer") {
            "" | "above" => 0,
            "below" => -1,
            "background" => i32::MIN,
            _ => return Err("unknown layer"),
        };
        self.put(Placement {
            serial,
            id: place,
            line: cursor.line,
            col: cursor.col,
            size,
            offset: (0.0, 0.0),
            source,
            fit,
            z,
            floating: false,
            fragile: false,
        });
        let advance = Advance {
            cols: size.0.ceil() as usize,
            rows: size.1.ceil() as usize,
        };
        Ok((String::new(), (text("cursor") != "stay").then_some(advance)))
    }
}

struct Stamp {
    from: (usize, usize),
    to: (usize, usize),
    size: (usize, usize),
    replace: bool,
}

impl Stamp {
    fn fits(&self, at: (usize, usize), area: (usize, usize)) -> bool {
        at.0 + self.size.0 <= area.0 && at.1 + self.size.1 <= area.1
    }

    fn press(&self, canvas: &mut [u8], width: usize, over: &[u8], over_width: usize) {
        let cols = self.size.0.min(width.saturating_sub(self.to.0));
        let height = canvas.len() / 4 / width.max(1);
        let rows = self.size.1.min(height.saturating_sub(self.to.1));
        if cols == 0 {
            return;
        }
        for row in 0..rows {
            let to = 4 * ((self.to.1 + row) * width + self.to.0);
            let from = 4 * ((self.from.1 + row) * over_width + self.from.0);
            let (Some(under), Some(over)) = (
                canvas.get_mut(to..to + 4 * cols),
                over.get(from..from + 4 * cols),
            ) else {
                return;
            };
            if self.replace {
                under.copy_from_slice(over);
                continue;
            }
            let pixels = under.as_chunks_mut::<4>().0.iter_mut();
            for (under, over) in pixels.zip(over.as_chunks::<4>().0) {
                *under = blend(*under, *over);
            }
        }
    }
}

fn blend(under: [u8; 4], over: [u8; 4]) -> [u8; 4] {
    if over[3] == 255 || under[3] == 0 {
        return over;
    }
    let (above, below) = (u32::from(over[3]), u32::from(under[3]));
    if above == 0 {
        return under;
    }
    let share = below * (255 - above);
    let total = above * 255 + share;
    let mut out = [0; 4];
    for channel in 0..3 {
        let sum = u32::from(over[channel]) * above * 255 + u32::from(under[channel]) * share;
        out[channel] = ((sum + total / 2) / total) as u8;
    }
    out[3] = ((total + 127) / 255) as u8;
    out
}

fn gap(asked: i64) -> Option<u32> {
    (asked != 0).then(|| u32::try_from(asked.max(0)).unwrap_or(u32::MAX))
}

fn supported(command: &Command) -> Outcome {
    let action = u8::try_from(command.get(b'e')).unwrap_or(0);
    let keys: &[u8] = match action {
        b't' | b'q' => b"tofsvSO",
        b'T' => b"tofsvSOpxywhXYcrCUz",
        b'p' => b"pxywhXYcrCUz",
        b'd' => b"dpxyz",
        b'f' => b"tofsvSOxycrzXY",
        b'a' => b"svrcz",
        b'c' => b"rcxywhXYC",
        _ => b"",
    };
    let mut reply = format!("i={}", command.number(b'i'));
    if !keys.is_empty() {
        reply.push_str(&format!(",e={}", char::from(action)));
    }
    for key in keys {
        let letter = match key {
            b't' => command.medium,
            b'o' => command.compression,
            b'd' => command.delete,
            _ => 0,
        };
        let value = command.get(*key);
        let known = match key {
            b'f' => [24, 32, 100].contains(&value),
            b's' if action == b'a' => (1..=3).contains(&value),
            b'C' | b'U' => value == 1,
            b'X' if action == b'f' => value == 1,
            _ => value != 0,
        };
        if letter != 0 {
            reply.push_str(&format!(",{}={}", char::from(*key), char::from(letter)));
        } else if known {
            reply.push_str(&format!(",{}={value}", char::from(*key)));
        }
    }
    let wanted = command.number(b'i') != 0 && command.get(b'q') == 0;
    Outcome {
        reply: wanted.then(|| format!("\x1b_G{reply};OK\x1b\\")),
        advance: None,
    }
}

fn automatic_size(
    wanted: (Option<f32>, Option<f32>),
    image: (u32, u32),
    cursor: Cursor,
) -> (f32, f32) {
    let cell = cursor.cell;
    let (width, height) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let ratio = height / width;
    match wanted {
        (Some(cols), Some(rows)) => (cols, rows),
        (Some(cols), None) => (cols, cols * cell.0 * ratio / cell.1),
        (None, Some(rows)) => (rows * cell.1 / ratio / cell.0, rows),
        (None, None) => {
            let available = (cursor.cols - cursor.col) as f32 * cell.0;
            let scale = (available / width).min(1.0);
            (width * scale / cell.0, height * scale / cell.1)
        }
    }
}

fn crop_source(image: &Image, [x, y, w, h]: [f32; 4]) -> Option<[f32; 4]> {
    let (width, height) = (image.width as f32, image.height as f32);
    let w = if w > 0.0 { w } else { width };
    let h = if h > 0.0 { h } else { height };
    let (w, h) = (w.min(width - x), h.min(height - y));
    (x >= 0.0 && y >= 0.0 && w >= 1.0 && h >= 1.0).then_some([x, y, w, h])
}

fn load_kitty(command: &Command, mut data: Vec<u8>) -> Result<Decoded, &'static str> {
    let medium = match command.medium {
        0 | b'd' => None,
        b'f' => Some(Medium::File),
        b't' => Some(Medium::Temporary),
        b's' => Some(Medium::Shared),
        _ => return Err("EINVAL:unknown medium"),
    };
    if let Some(medium) = medium {
        let name = String::from_utf8(data).map_err(|_| UNREADABLE)?;
        let (offset, size) = (command.number(b'O').into(), command.number(b'S').into());
        data = decode::read_file(&name, medium, offset, size).ok_or(UNREADABLE)?;
    }
    if command.compression == b'z' {
        data = decode::inflate(&data).map_err(|_| "EINVAL:could not decompress")?;
    }
    let (width, height) = (command.number(b's'), command.number(b'v'));
    let result = match command.get(b'f') {
        100 => decode::encoded(&data, Some(ImageFormat::Png)),
        24 => decode::raw(data, width, height, false),
        0 | 32 => decode::raw(data, width, height, true),
        _ => return Err("EINVAL:unsupported format"),
    };
    result.map_err(|_| {
        if medium.is_some() {
            UNREADABLE
        } else {
            "EINVAL:bad image data"
        }
    })
}

fn load_zest(
    options: &HashMap<String, String>,
    mut data: Vec<u8>,
) -> Result<Decoded, &'static str> {
    let text = |key: &str| options.get(key).map_or("", String::as_str);
    let medium = match text("from") {
        "" | "data" => None,
        "file" => Some(Medium::File),
        "temp" => Some(Medium::Temporary),
        "shm" => Some(Medium::Shared),
        _ => return Err("unknown source"),
    };
    if let Some(medium) = medium {
        let name = String::from_utf8(data).map_err(|_| "could not read file")?;
        data = decode::read_file(&name, medium, 0, 0).ok_or("could not read file")?;
    }
    match text("compress") {
        "" => {}
        "zlib" => data = decode::inflate(&data)?,
        _ => return Err("unknown compression"),
    }
    let side = |key: &str| text(key).parse::<u32>().unwrap_or(0);
    let (width, height) = (side("width"), side("height"));
    let transfer = match text("color") {
        "" | "srgb" => Transfer::Srgb,
        "linear" => Transfer::Linear,
        "pq" => Transfer::Pq,
        _ => return Err("unknown color"),
    };
    let result = match text("format") {
        "" | "auto" if text("animate") == "no" => decode::encoded(&data, None),
        "" | "auto" => decode::animated(&data, QUOTA),
        "rgb8" => decode::raw(data, width, height, false),
        "rgba8" => decode::raw(data, width, height, true),
        "rgba16" => decode::deep(&data, width, height, false, transfer),
        "rgba16f" => decode::deep(&data, width, height, true, transfer),
        _ => return Err("unknown format"),
    };
    result.map_err(|error| {
        if medium.is_some() {
            "could not read file"
        } else {
            error
        }
    })
}

fn kitty_reply(command: &Command, result: Result<Option<Advance>, &'static str>) -> Outcome {
    let (id, number) = (command.number(b'i'), command.number(b'I'));
    let quiet = command.get(b'q');
    let (message, advance) = match result {
        Ok(advance) => ((quiet == 0).then_some("OK"), advance),
        Err(error) => ((quiet < 2).then_some(error), None),
    };
    let reply = message.filter(|_| id != 0 || number != 0).map(|message| {
        let mut keys = Vec::new();
        let frame = match command.action {
            b'f' | b'a' => command.number(b'r'),
            _ => 0,
        };
        for (name, value) in [
            ("i", id),
            ("I", number),
            ("p", command.number(b'p')),
            ("r", frame),
        ] {
            if value != 0 {
                keys.push(format!("{name}={value}"));
            }
        }
        format!("\x1b_G{};{message}\x1b\\", keys.join(","))
    });
    Outcome { reply, advance }
}
