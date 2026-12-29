use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use half::f16;
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::LoopCount;
use image::{AnimationDecoder, ImageDecoder, ImageFormat, ImageReader, ImageResult, Limits};

use crate::graphics::Pixels;

pub const MAX_BYTES: usize = 400 * 1024 * 1024;
pub const MAX_SIDE: u32 = 16_384;
const SDR_WHITE_NITS: f32 = 203.0;
const HURRIED: u32 = 10;
const UNHURRIED: u32 = 100;

pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<(Pixels, u32)>,
    pub plays: u32,
}

impl Decoded {
    fn still(width: u32, height: u32, pixels: Pixels) -> Self {
        Self {
            width,
            height,
            frames: vec![(pixels, 0)],
            plays: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Srgb,
    Linear,
    Pq,
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_BYTES as u64);
    limits
}

fn film<'a, D: AnimationDecoder<'a>>(
    decoder: D,
    (width, height): (u32, u32),
    room: usize,
) -> Option<Decoded> {
    let plays = match decoder.loop_count() {
        LoopCount::Infinite => 0,
        LoopCount::Finite(plays) => plays.get(),
    };
    let size = expected(width, height, 4).ok()?;
    let mut frames = Vec::new();
    for frame in decoder.into_frames() {
        let Ok(frame) = frame else { break };
        if (frames.len() + 1) * size > room {
            return None;
        }
        let (ms, parts) = frame.delay().numer_denom_ms();
        let gap = ms / parts.max(1);
        let gap = if gap <= HURRIED { UNHURRIED } else { gap };
        let pixels = frame.into_buffer().into_raw();
        if pixels.len() != size {
            return None;
        }
        frames.push((Pixels::Srgb8(pixels.into()), gap));
    }
    (frames.len() > 1).then_some(Decoded {
        width,
        height,
        frames,
        plays,
    })
}

fn moving(data: &[u8], room: usize) -> ImageResult<Option<Decoded>> {
    let from = Cursor::new(data);
    Ok(match image::guess_format(data)? {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(from)?;
            decoder.set_limits(limits())?;
            let size = decoder.dimensions();
            let repeats = [&b"NETSCAPE2.0"[..], b"ANIMEXTS1.0"]
                .iter()
                .any(|mark| data.windows(mark.len()).any(|part| part == *mark));
            film(decoder, size, room).map(|mut film| {
                film.plays = match (repeats, film.plays) {
                    (false, _) => 1,
                    (true, 0) => 0,
                    (true, again) => again.saturating_add(1),
                };
                film
            })
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(from)?;
            decoder.set_limits(limits())?;
            let size = decoder.dimensions();
            let moves = decoder.has_animation();
            moves.then(|| film(decoder, size, room)).flatten()
        }
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(from, limits())?;
            let size = decoder.dimensions();
            if decoder.is_apng()? {
                film(decoder.apng()?, size, room)
            } else {
                None
            }
        }
        _ => None,
    })
}

pub fn animated(data: &[u8], room: usize) -> Result<Decoded, &'static str> {
    match moving(data, room) {
        Ok(Some(film)) => Ok(film),
        _ => encoded(data, None),
    }
}

pub fn encoded(data: &[u8], format: Option<ImageFormat>) -> Result<Decoded, &'static str> {
    let mut reader = ImageReader::new(Cursor::new(data));
    match format {
        Some(format) => reader.set_format(format),
        None => {
            reader = reader
                .with_guessed_format()
                .map_err(|_| "unknown image format")?;
        }
    }
    reader.limits(limits());
    let image = reader
        .decode()
        .map_err(|_| "could not decode image")?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Decoded::still(
        width,
        height,
        Pixels::Srgb8(image.into_raw().into()),
    ))
}

fn expected(width: u32, height: u32, stride: usize) -> Result<usize, &'static str> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err("bad image size");
    }
    let bytes = width as usize * height as usize * stride;
    if bytes > MAX_BYTES {
        return Err("image too large");
    }
    Ok(bytes)
}

pub fn raw(data: Vec<u8>, width: u32, height: u32, alpha: bool) -> Result<Decoded, &'static str> {
    let bytes = expected(width, height, if alpha { 4 } else { 3 })?;
    if data.len() < bytes {
        return Err("not enough image data");
    }
    let pixels: Arc<[u8]> = if alpha {
        data[..bytes].into()
    } else {
        data[..bytes]
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect()
    };
    Ok(Decoded::still(width, height, Pixels::Srgb8(pixels)))
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn pq_to_linear(c: f32) -> f32 {
    let power = c.clamp(0.0, 1.0).powf(1.0 / 78.84375);
    let ratio = (power - 0.8359375).max(0.0) / (18.851_563 - 18.6875 * power);
    ratio.powf(1.0 / 0.159_301_76) * 10_000.0 / SDR_WHITE_NITS
}

fn to_linear(rgb: [f32; 3], transfer: Transfer) -> [f32; 3] {
    match transfer {
        Transfer::Linear => rgb,
        Transfer::Srgb => rgb.map(srgb_to_linear),
        Transfer::Pq => {
            let [r, g, b] = rgb.map(pq_to_linear);
            [
                1.660_491 * r - 0.587_641_1 * g - 0.072_849_9 * b,
                -0.124_550_5 * r + 1.132_899_9 * g - 0.008_349_4 * b,
                -0.018_150_8 * r - 0.100_578_9 * g + 1.118_729_7 * b,
            ]
        }
    }
}

pub fn deep(
    data: &[u8],
    width: u32,
    height: u32,
    float: bool,
    transfer: Transfer,
) -> Result<Decoded, &'static str> {
    let bytes = expected(width, height, 8)?;
    if data.len() < bytes {
        return Err("not enough image data");
    }
    let mut pixels = Vec::with_capacity(bytes / 2);
    for pixel in data[..bytes].as_chunks::<8>().0 {
        let channel = |i: usize| {
            let pair = [pixel[2 * i], pixel[2 * i + 1]];
            let value = if float {
                f16::from_le_bytes(pair).to_f32()
            } else {
                f32::from(u16::from_le_bytes(pair)) / 65535.0
            };
            if value.is_finite() { value } else { 0.0 }
        };
        let rgb = to_linear([channel(0), channel(1), channel(2)], transfer);
        pixels.extend(rgb.map(|c| f16::from_f32(c.clamp(0.0, 1000.0))));
        pixels.push(f16::from_f32(channel(3).clamp(0.0, 1.0)));
    }
    Ok(Decoded::still(
        width,
        height,
        Pixels::LinearF16(pixels.into()),
    ))
}

pub fn inflate(data: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| "could not decompress")?;
    if out.len() > MAX_BYTES {
        return Err("image too large");
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medium {
    File,
    Temporary,
    Shared,
}

fn is_temporary(path: &Path) -> bool {
    let known = [
        PathBuf::from("/tmp"),
        PathBuf::from("/dev/shm"),
        std::env::temp_dir(),
    ];
    path.to_string_lossy().contains("tty-graphics-protocol")
        && known
            .iter()
            .filter_map(|dir| dir.canonicalize().ok())
            .any(|dir| path.starts_with(dir))
}

pub fn read_file(name: &str, medium: Medium, offset: u64, size: u64) -> Option<Vec<u8>> {
    let path = match medium {
        Medium::Shared => {
            let name = name.strip_prefix('/').unwrap_or(name);
            if name.is_empty() || name.contains('/') || name.starts_with('.') {
                return None;
            }
            Path::new("/dev/shm").join(name)
        }
        _ => {
            let path = match name.strip_prefix("~/") {
                Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
                None => PathBuf::from(name),
            };
            let path = path.canonicalize().ok()?;
            let shared = path.starts_with("/dev/shm");
            if ["/proc", "/sys", "/dev"]
                .iter()
                .any(|d| path.starts_with(d))
                && !shared
            {
                return None;
            }
            path
        }
    };
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut file = File::open(&path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let limit = if size > 0 { size } else { MAX_BYTES as u64 };
    if limit > MAX_BYTES as u64 {
        return None;
    }
    let mut data = Vec::new();
    file.take(limit).read_to_end(&mut data).ok()?;
    if medium == Medium::Shared || (medium == Medium::Temporary && is_temporary(&path)) {
        let _ = fs::remove_file(&path);
    }
    (size == 0 || data.len() as u64 == size).then_some(data)
}

const SIXEL_COLORS: [[u8; 3]; 16] = [
    [0, 0, 0],
    [51, 51, 204],
    [204, 36, 36],
    [51, 204, 51],
    [204, 51, 204],
    [51, 204, 204],
    [204, 204, 51],
    [135, 135, 135],
    [66, 66, 66],
    [84, 84, 153],
    [153, 66, 66],
    [84, 153, 84],
    [153, 84, 153],
    [84, 153, 153],
    [153, 153, 84],
    [204, 204, 204],
];

fn hls(hue: u32, lightness: u32, saturation: u32) -> [u8; 3] {
    let h = ((hue + 240) % 360) as f32 / 60.0;
    let l = lightness.min(100) as f32 / 100.0;
    let s = saturation.min(100) as f32 / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + l - c / 2.0) * 255.0).round() as u8)
}

struct Canvas {
    rows: Vec<Vec<[u8; 4]>>,
    width: usize,
    area: usize,
}

impl Canvas {
    fn paint(&mut self, x: usize, y: usize, count: usize, color: [u8; 4]) -> bool {
        let end = x + count;
        if end > MAX_SIDE as usize || y >= MAX_SIDE as usize {
            return false;
        }
        if self.rows.len() <= y {
            self.rows.resize_with(y + 1, Vec::new);
        }
        let row = &mut self.rows[y];
        if row.len() < end {
            self.area += end - row.len();
            row.resize(end, [0; 4]);
        }
        row[x..end].fill(color);
        self.width = self.width.max(end);
        self.area * 4 <= MAX_BYTES
    }
}

pub fn sixel(data: &[u8]) -> Result<Decoded, &'static str> {
    let mut palette = vec![[0u8, 0, 0, 255]; 1024];
    for (slot, [r, g, b]) in palette.iter_mut().zip(SIXEL_COLORS) {
        *slot = [r, g, b, 255];
    }
    let mut canvas = Canvas {
        rows: Vec::new(),
        width: 0,
        area: 0,
    };
    let (mut x, mut y, mut color, mut repeat) = (0usize, 0usize, 0usize, 1usize);
    let mut raster = (0u32, 0u32);
    let mut index = 0;
    let numbers = |index: &mut usize| -> Vec<u32> {
        let mut values = vec![0u32];
        while let Some(byte) = data.get(*index) {
            match byte {
                b'0'..=b'9' => {
                    let last = values.len() - 1;
                    values[last] = values[last]
                        .saturating_mul(10)
                        .saturating_add(u32::from(byte - b'0'));
                }
                b';' if values.len() < 8 => values.push(0),
                _ => break,
            }
            *index += 1;
        }
        values
    };
    while let Some(byte) = data.get(index).copied() {
        index += 1;
        match byte {
            b'"' => {
                let values = numbers(&mut index);
                if let [_, _, width, height, ..] = values[..] {
                    raster = (width.min(MAX_SIDE), height.min(MAX_SIDE));
                }
            }
            b'#' => {
                let values = numbers(&mut index);
                color = values[0] as usize % palette.len();
                if let [_, space, a, b, c, ..] = values[..] {
                    let percent = |v: u32| (v.min(100) * 255 / 100) as u8;
                    let [r, g, b] = if space == 1 {
                        hls(a, b, c)
                    } else {
                        [percent(a), percent(b), percent(c)]
                    };
                    palette[color] = [r, g, b, 255];
                }
            }
            b'!' => repeat = numbers(&mut index)[0].clamp(1, MAX_SIDE) as usize,
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y += 6;
                if y >= MAX_SIDE as usize {
                    break;
                }
            }
            b'?'..=b'~' => {
                let bits = byte - b'?';
                for bit in 0..6 {
                    if bits & (1 << bit) != 0 && !canvas.paint(x, y + bit, repeat, palette[color]) {
                        return Err("image too large");
                    }
                }
                x += repeat;
                repeat = 1;
            }
            _ => {}
        }
    }
    let width = canvas.width.max(raster.0 as usize);
    let height = canvas.rows.len().max(raster.1 as usize);
    expected(width as u32, height as u32, 4)?;
    let mut pixels = Vec::with_capacity(width * height * 4);
    canvas.rows.resize_with(height, Vec::new);
    for mut row in canvas.rows {
        row.resize(width, [0; 4]);
        pixels.extend(row.into_iter().flatten());
    }
    Ok(Decoded::still(
        width as u32,
        height as u32,
        Pixels::Srgb8(pixels.into()),
    ))
}
