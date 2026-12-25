#![allow(deprecated)]

use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use drm::Device as BasicDevice;
use drm::buffer::{Buffer, DrmFourcc};
use drm::control::dumbbuffer::{DumbBuffer, DumbMapping};
use drm::control::{
    Device as ControlDevice, Event, Mode, ModeTypeFlags, PageFlipFlags, connector, crtc,
    framebuffer,
};
use libseat::Device;

use super::TtyError;
use super::seat::Session;
use crate::config::TtyConfig;

const FLIP_TIMEOUT: Duration = Duration::from_secs(1);
const DENIED_TIMEOUT: Duration = Duration::from_secs(5);
const DENIED_RETRY: Duration = Duration::from_millis(100);
const CURSOR: u32 = 64;

pub struct Card(Device);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl BasicDevice for Card {}
impl ControlDevice for Card {}

struct Surface {
    mapping: Option<DumbMapping<'static>>,
    buffer: Box<DumbBuffer>,
    framebuffer: framebuffer::Handle,
}

impl Surface {
    fn new(card: &Card, width: u32, height: u32, format: DrmFourcc) -> std::io::Result<Self> {
        let mut buffer = Box::new(card.create_dumb_buffer((width, height), format, 32)?);
        let framebuffer = match card.add_framebuffer(buffer.as_ref(), 24, 32) {
            Ok(framebuffer) => framebuffer,
            Err(error) => {
                let _ = card.destroy_dumb_buffer(*buffer);
                return Err(error);
            }
        };
        let mapping = card.map_dumb_buffer(&mut buffer).map(|mapping| unsafe {
            std::mem::transmute::<DumbMapping<'_>, DumbMapping<'static>>(mapping)
        });
        match mapping {
            Ok(mapping) => Ok(Self {
                mapping: Some(mapping),
                buffer,
                framebuffer,
            }),
            Err(error) => {
                let _ = card.destroy_framebuffer(framebuffer);
                let _ = card.destroy_dumb_buffer(*buffer);
                Err(error)
            }
        }
    }

    fn destroy(mut self, card: &Card) {
        drop(self.mapping.take());
        let _ = card.destroy_framebuffer(self.framebuffer);
        let _ = card.destroy_dumb_buffer(*self.buffer);
    }
}

struct Monitor {
    name: String,
    connector: connector::Handle,
    crtc: crtc::Handle,
    modes: Vec<Mode>,
    millimetres: Option<(u32, u32)>,
}

type Saved = (
    crtc::Handle,
    Option<framebuffer::Handle>,
    (u32, u32),
    Vec<connector::Handle>,
    Option<Mode>,
);

pub struct Output {
    monitor: Monitor,
    mode: Mode,
    surfaces: Vec<Surface>,
    front: usize,
    flipping: Option<Instant>,
    fresh: bool,
    cursor: Option<DumbBuffer>,
    pointer: Option<(f64, f64)>,
}

pub struct Display {
    session: Session,
    card: Option<Card>,
    outputs: Vec<Output>,
    saved: Vec<Saved>,
    quieted: bool,
    denied: Option<Instant>,
}

fn monitors(card: &Card, known: &[Output]) -> std::io::Result<Vec<Monitor>> {
    let resources = card.resource_handles()?;
    let connected: Vec<connector::Info> = resources
        .connectors()
        .iter()
        .filter_map(|handle| card.get_connector(*handle, true).ok())
        .filter(|info| info.state() == connector::State::Connected && !info.modes().is_empty())
        .collect();
    let keeps = |info: &connector::Info| {
        known
            .iter()
            .find(|output| output.monitor.connector == info.handle())
            .map(|output| output.monitor.crtc)
    };
    let mut taken: Vec<crtc::Handle> = connected.iter().filter_map(keeps).collect();
    let mut found = Vec::new();
    for info in connected {
        let crtc = keeps(&info).or_else(|| {
            let current = info
                .current_encoder()
                .and_then(|encoder| card.get_encoder(encoder).ok())
                .and_then(|encoder| encoder.crtc());
            let possible = info
                .encoders()
                .iter()
                .filter_map(|encoder| card.get_encoder(*encoder).ok())
                .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()));
            let crtc = current
                .into_iter()
                .chain(possible)
                .find(|crtc| !taken.contains(crtc))?;
            taken.push(crtc);
            Some(crtc)
        });
        let Some(crtc) = crtc else { continue };
        found.push(Monitor {
            name: info.to_string(),
            connector: info.handle(),
            crtc,
            modes: info.modes().to_vec(),
            millimetres: info.size().filter(|(w, h)| *w > 0 && *h > 0),
        });
    }
    Ok(found)
}

fn area(mode: &Mode) -> u32 {
    let (width, height) = mode.size();
    u32::from(width) * u32::from(height)
}

fn preferred(monitor: &Monitor) -> Mode {
    let modes = &monitor.modes;
    *modes
        .iter()
        .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| modes.iter().max_by_key(|mode| area(mode)))
        .unwrap_or(&modes[0])
}

fn fastest(monitor: &Monitor) -> Mode {
    let base = preferred(monitor);
    monitor
        .modes
        .iter()
        .filter(|mode| mode.size() == base.size())
        .max_by_key(|mode| mode.vrefresh())
        .copied()
        .unwrap_or(base)
}

fn arrow(scale: f32) -> impl Fn(u32, u32) -> Option<bool> {
    const SHAPE: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 16.0),
        (3.6, 12.6),
        (6.0, 18.0),
        (8.4, 17.0),
        (6.1, 11.6),
        (11.0, 11.4),
    ];
    let inside = move |x: f32, y: f32| {
        let mut hit = false;
        for (index, a) in SHAPE.iter().enumerate() {
            let b = SHAPE[(index + 1) % SHAPE.len()];
            if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
                hit = !hit;
            }
        }
        hit
    };
    move |x, y| {
        let at = |dx: f32, dy: f32| {
            inside(
                (x as f32 + 0.5 + dx) / scale - 0.6,
                (y as f32 + 0.5 + dy) / scale - 0.6,
            )
        };
        if !at(0.0, 0.0) {
            return None;
        }
        let edge = 1.0;
        Some(at(edge, 0.0) && at(-edge, 0.0) && at(0.0, edge) && at(0.0, -edge))
    }
}

impl Output {
    fn new(card: &Card, monitor: Monitor, config: &TtyConfig) -> std::io::Result<Self> {
        let mut output = Self {
            mode: fastest(&monitor),
            monitor,
            surfaces: Vec::new(),
            front: 0,
            flipping: None,
            fresh: true,
            cursor: None,
            pointer: None,
        };
        let (width, height) = output.size();
        for _ in 0..2 {
            match Surface::new(card, width, height, DrmFourcc::Xrgb8888) {
                Ok(surface) => output.surfaces.push(surface),
                Err(error) => {
                    output.destroy(card);
                    return Err(error);
                }
            }
        }
        output.cursor = cursor(card, output.scale(config));
        Ok(output)
    }

    fn destroy(self, card: &Card) {
        for surface in self.surfaces {
            surface.destroy(card);
        }
        if let Some(cursor) = self.cursor {
            let _ = card.destroy_dumb_buffer(cursor);
        }
    }

    pub fn name(&self) -> &str {
        &self.monitor.name
    }

    pub fn size(&self) -> (u32, u32) {
        let (width, height) = self.mode.size();
        (width.into(), height.into())
    }

    pub fn scale(&self, config: &TtyConfig) -> f32 {
        if config.scale > 0.0 {
            return config.scale.clamp(0.5, 4.0);
        }
        let Some((width, _)) = self.monitor.millimetres else {
            return 1.0;
        };
        let dpi = self.size().0 as f32 * 25.4 / width as f32;
        if (140.0..600.0).contains(&dpi) {
            ((dpi / 96.0 * 4.0).round() / 4.0).clamp(1.0, 3.0)
        } else {
            1.0
        }
    }

    pub fn ready(&mut self) -> bool {
        if self
            .flipping
            .is_some_and(|since| since.elapsed() > FLIP_TIMEOUT)
        {
            self.flipping = None;
            self.fresh = true;
        }
        self.flipping.is_none()
    }

    fn back(&mut self) -> Option<(&mut [u8], usize)> {
        let surface = &mut self.surfaces[1 - self.front];
        let pitch = surface.buffer.pitch() as usize;
        Some((surface.mapping.as_mut()?.as_mut(), pitch))
    }

    pub fn write(&mut self, pixels: &[u8], stride: usize) {
        let row = 4 * self.size().0 as usize;
        let Some((target, pitch)) = self.back() else {
            return;
        };
        for (target, source) in target.chunks_mut(pitch).zip(pixels.chunks(stride)) {
            target[..row].copy_from_slice(&source[..row]);
        }
    }

    pub fn clear(&mut self) {
        if let Some((target, _)) = self.back() {
            target.fill(0);
        }
    }

    fn show(&mut self, card: &Card) -> std::io::Result<()> {
        let back = 1 - self.front;
        let framebuffer = self.surfaces[back].framebuffer;
        let crtc = self.monitor.crtc;
        if !self.fresh
            && card
                .page_flip(crtc, framebuffer, PageFlipFlags::EVENT, None)
                .is_ok()
        {
            self.front = back;
            self.flipping = Some(Instant::now());
            return Ok(());
        }
        let connectors = [self.monitor.connector];
        let attempt =
            |mode| card.set_crtc(crtc, Some(framebuffer), (0, 0), &connectors, Some(mode));
        let fallback = preferred(&self.monitor);
        match attempt(self.mode) {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(error);
            }
            Err(_) if fallback.size() == self.mode.size() => {
                attempt(fallback)?;
                self.mode = fallback;
            }
            result => result?,
        }
        self.front = back;
        self.fresh = false;
        self.show_pointer(card);
        Ok(())
    }

    fn show_pointer(&self, card: &Card) {
        let crtc = self.monitor.crtc;
        let shape = self.cursor.as_ref().filter(|_| self.pointer.is_some());
        if card.set_cursor2(crtc, shape, (0, 0)).is_err() {
            let _ = card.set_cursor(crtc, shape);
        }
        if let Some((x, y)) = self.pointer {
            let _ = card.move_cursor(crtc, (x as i32, y as i32));
        }
    }
}

fn cursor(card: &Card, scale: f32) -> Option<DumbBuffer> {
    let size = (CURSOR, CURSOR);
    let mut buffer = card
        .create_dumb_buffer(size, DrmFourcc::Argb8888, 32)
        .ok()?;
    let pitch = buffer.pitch() as usize;
    let shape = arrow(scale.min(3.0));
    if let Ok(mut mapping) = card.map_dumb_buffer(&mut buffer) {
        for (y, row) in mapping.as_mut().chunks_mut(pitch).enumerate() {
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *pixel = match shape(x as u32, y as u32) {
                    Some(true) => [255; 4],
                    Some(false) => [0, 0, 0, 255],
                    None => [0; 4],
                };
            }
        }
    }
    Some(buffer)
}

fn read_saved(card: &Card) -> std::io::Result<Vec<Saved>> {
    let resources = card.resource_handles()?;
    let lit: Vec<(connector::Handle, crtc::Handle)> = resources
        .connectors()
        .iter()
        .filter_map(|handle| {
            let info = card.get_connector(*handle, false).ok()?;
            let encoder = card.get_encoder(info.current_encoder()?).ok()?;
            Some((*handle, encoder.crtc()?))
        })
        .collect();
    Ok(resources
        .crtcs()
        .iter()
        .filter_map(|handle| {
            let info = card.get_crtc(*handle).ok()?;
            let connectors = lit
                .iter()
                .filter(|(_, crtc)| crtc == handle)
                .map(|(connector, _)| *connector)
                .collect();
            Some((
                *handle,
                info.framebuffer(),
                info.position(),
                connectors,
                info.mode(),
            ))
        })
        .collect())
}

impl Display {
    pub fn open(session: &Session, config: &TtyConfig) -> Result<Self, TtyError> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
            .map_err(|_| TtyError::NoScreen)?
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("card"))
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        let mut failure = None;
        let mut best: Option<(Card, usize)> = None;
        for path in paths {
            let card = match session.open_card(&path) {
                Ok(device) => Card(device),
                Err(error) => {
                    failure = Some(error);
                    continue;
                }
            };
            let dumb = card
                .get_driver_capability(drm::DriverCapability::DumbBuffer)
                .is_ok_and(|value| value != 0);
            let found = if dumb {
                monitors(&card, &[]).map_or(0, |found| found.len())
            } else {
                0
            };
            if found > best.as_ref().map_or(0, |(_, count)| *count) {
                if let Some((old, _)) = best.replace((card, found)) {
                    session.close(old.0);
                }
            } else {
                session.close(card.0);
            }
        }
        let Some((card, _)) = best else {
            return Err(match failure {
                Some(error) => TtyError::System("could not open the graphics card", error),
                None => TtyError::NoScreen,
            });
        };
        let mut display = Self {
            session: session.clone(),
            saved: read_saved(&card).unwrap_or_default(),
            card: Some(card),
            outputs: Vec::new(),
            quieted: false,
            denied: None,
        };
        display.rescan(config);
        if display.outputs.is_empty() {
            return Err(TtyError::NoScreen);
        }
        Ok(display)
    }

    fn card(&self) -> &Card {
        self.card.as_ref().expect("the card stays open until drop")
    }

    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    pub fn output(&mut self, name: &str) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|o| o.monitor.name == name)
    }

    pub fn largest(&self) -> Option<&Output> {
        self.outputs.iter().max_by_key(|output| area(&output.mode))
    }

    pub fn rescan(&mut self, config: &TtyConfig) -> bool {
        let card = self.card.as_ref().expect("the card stays open until drop");
        let Ok(found) = monitors(card, &self.outputs) else {
            return false;
        };
        let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.outputs)
            .into_iter()
            .partition(|output| {
                found.iter().any(|monitor| {
                    monitor.connector == output.monitor.connector
                        && monitor.modes.contains(&output.mode)
                })
            });
        self.outputs = kept;
        let mut changed = !gone.is_empty();
        for output in gone {
            let _ = card.set_cursor(output.monitor.crtc, None::<&DumbBuffer>);
            let _ = card.set_crtc(output.monitor.crtc, None, (0, 0), &[], None);
            output.destroy(card);
        }
        for monitor in found {
            if self
                .outputs
                .iter()
                .any(|output| output.monitor.connector == monitor.connector)
            {
                continue;
            }
            if let Ok(output) = Output::new(card, monitor, config) {
                self.outputs.push(output);
                changed = true;
            }
        }
        changed
    }

    pub fn show(&mut self, name: &str) -> Result<bool, TtyError> {
        self.quiet_others();
        let card = self.card.as_ref().expect("the card stays open until drop");
        let Some(index) = self.outputs.iter().position(|o| o.monitor.name == name) else {
            return Ok(false);
        };
        match self.outputs[index].show(card) {
            Ok(()) => {
                self.denied = None;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                self.outputs[index].fresh = true;
                self.quieted = false;
                let since = *self.denied.get_or_insert_with(Instant::now);
                if since.elapsed() > DENIED_TIMEOUT {
                    return Err(TtyError::System("lost control of the monitors", error));
                }
                Ok(false)
            }
            Err(error) if self.outputs.len() == 1 => Err(TtyError::System(
                "could not show a picture on the monitor",
                error,
            )),
            Err(_) => {
                self.outputs.remove(index).destroy(card);
                Ok(false)
            }
        }
    }

    fn quiet_others(&mut self) {
        if std::mem::replace(&mut self.quieted, true) {
            return;
        }
        let card = self.card();
        let Ok(resources) = card.resource_handles() else {
            return;
        };
        for crtc in resources.crtcs() {
            let ours = self.outputs.iter().any(|o| o.monitor.crtc == *crtc);
            let lit = card.get_crtc(*crtc).is_ok_and(|info| info.mode().is_some());
            if !ours && lit {
                let _ = card.set_crtc(*crtc, None, (0, 0), &[], None);
            }
        }
    }

    pub fn poll_fd(&self) -> RawFd {
        self.card().as_fd().as_raw_fd()
    }

    pub fn deadline(&self) -> Option<Instant> {
        let flips = self
            .outputs
            .iter()
            .filter_map(|output| output.flipping)
            .map(|since| since + FLIP_TIMEOUT);
        let retry = self.denied.map(|_| Instant::now() + DENIED_RETRY);
        flips.chain(retry).min()
    }

    pub fn finish_flips(&mut self) {
        let Ok(events) = self.card().receive_events() else {
            return;
        };
        for event in events {
            if let Event::PageFlip(flip) = event {
                for output in &mut self.outputs {
                    if output.monitor.crtc == flip.crtc {
                        output.flipping = None;
                    }
                }
            }
        }
    }

    pub fn reactivate(&mut self) {
        self.quieted = false;
        self.denied = None;
        for output in &mut self.outputs {
            output.flipping = None;
            output.fresh = true;
        }
    }

    pub fn move_pointer(&mut self, name: &str, position: (f64, f64)) {
        let card = self.card.as_ref().expect("the card stays open until drop");
        for output in &mut self.outputs {
            if output.monitor.name != name {
                if output.pointer.take().is_some() {
                    output.show_pointer(card);
                }
            } else if output.pointer.replace(position).is_none() {
                output.show_pointer(card);
            } else {
                let at = (position.0 as i32, position.1 as i32);
                let _ = card.move_cursor(output.monitor.crtc, at);
            }
        }
    }

    pub fn hide_pointer(&mut self) {
        self.move_pointer("", (0.0, 0.0));
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.close();
    }
}

impl Display {
    pub fn close(&mut self) {
        let Some(card) = self.card.take() else { return };
        for output in &self.outputs {
            let _ = card.set_cursor(output.monitor.crtc, None::<&DumbBuffer>);
        }
        for (crtc, framebuffer, position, connectors, mode) in &self.saved {
            if framebuffer.is_some() && mode.is_some() && !connectors.is_empty() {
                let _ = card.set_crtc(*crtc, *framebuffer, *position, connectors, *mode);
            }
        }
        for output in self.outputs.drain(..) {
            output.destroy(&card);
        }
        self.session.close(card.0);
    }
}
