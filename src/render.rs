use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytemuck::{Pod, Zeroable};
use thiserror::Error;
use unicode_width::UnicodeWidthChar;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;
use zestterm_vt::{
    Cell, CursorShape, Flags, PLACEHOLDER, Point, Row, Selection, SelectionKind, Terminal, ViMode,
};

use crate::animate::Corners;
use crate::config::{Position, Settings};
use crate::font::{ATLAS_SIZE, Fonts};
use crate::layout::Rect;
use crate::pictures::Pictures;
use crate::pty::GridSize;
use crate::status::{Span, Status};
use crate::theme::{self, Rgba};
use crate::trail::Trail;

const POINT: f32 = 96.0 / 72.0;
const SCENE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const SOLID: u32 = 0;
const MASK: u32 = 1;
const COLOR: u32 = 2;
const DIVIDER_ALPHA: u8 = 110;

#[derive(Error, Debug)]
pub enum RenderError {
    #[error("could not create the window surface: {0}")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("no usable graphics adapter: {0}")]
    Adapter(#[from] wgpu::RequestAdapterError),
    #[error("could not open the graphics device: {0}")]
    Device(#[from] wgpu::RequestDeviceError),
    #[error("the window surface is not supported by this adapter")]
    Unsupported,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    rect: [f32; 4],
    source: [f32; 2],
    color: [u8; 4],
    kind: u32,
}

enum Output {
    Window {
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        window: Arc<dyn Window>,
    },
    #[cfg_attr(not(feature = "tty"), allow(dead_code))]
    Memory {
        texture: wgpu::Texture,
        buffer: wgpu::Buffer,
    },
}

const PLAIN: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

fn memory_output(device: &wgpu::Device, width: u32, height: u32) -> Output {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("console"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PLAIN,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("console"),
        size: u64::from(stride(width)) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    Output::Memory { texture, buffer }
}

fn stride(width: u32) -> u32 {
    (4 * width).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn open_device(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'static>>,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), RenderError> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: surface,
        ..Default::default()
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))?;
    Ok((adapter, device, queue))
}

#[derive(Clone)]
#[cfg_attr(not(feature = "tty"), allow(dead_code))]
pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

#[cfg_attr(not(feature = "tty"), allow(dead_code))]
impl Gpu {
    pub fn open() -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let (_, device, queue) = open_device(&instance, None)?;
        Ok(Self { device, queue })
    }
}

pub struct Renderer {
    output: Output,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    atlas: wgpu::Texture,
    buffer: wgpu::Buffer,
    instances: Vec<Instance>,
    glyphs_from: usize,
    status_from: usize,
    buttons: Vec<Button>,
    pictures: Pictures,
    trail: Trail,
    present: wgpu::RenderPipeline,
    scene: wgpu::TextureView,
    scene_group: wgpu::BindGroup,
    settings: Settings,
    background: Rgba,
    zoom: f32,
    fonts: Fonts,
    scale: f32,
}

pub struct Frame<'a> {
    pub terminal: &'a Terminal,
    pub area: Rect,
    pub focused: bool,
    pub cursor: f32,
    pub trail: Option<Corners>,
    pub lag: f32,
    pub flash: f32,
    pub vi: Option<&'a ViMode>,
    pub selection: Option<Selection>,
    pub link: Option<Selection>,
}

#[derive(Default)]
pub struct Scene<'a> {
    pub frames: &'a [Frame<'a>],
    pub dividers: &'a [Rect],
    pub active: Option<Rect>,
    pub status: Option<Status>,
}

struct Caret {
    line: usize,
    col: usize,
    shape: CursorShape,
}

struct Lines {
    first: usize,
    count: usize,
    shift: f32,
}

struct Button {
    start: f32,
    end: f32,
    tab: usize,
}

struct Mark {
    first: usize,
    last: usize,
    foreground: Rgba,
    background: Rgba,
}

fn underline(
    out: &mut Vec<Instance>,
    flags: Flags,
    [x, y, width, height]: [f32; 4],
    line: f32,
    color: Rgba,
) {
    let base = y + height - 2.0 * line;
    if flags.contains(Flags::DOUBLE) {
        out.push(solid(x, base - line, width, line, color));
        out.push(solid(x, base + line, width, line, color));
    } else if flags.contains(Flags::CURLY) {
        let amplitude = 1.5 * line;
        let period = width.max(1.0);
        let mut offset = 0.0;
        while offset < width {
            let angle = (offset + 0.5) / period * std::f32::consts::TAU;
            let top = base - line + amplitude * angle.sin();
            out.push(solid(x + offset, top, 1.0, 1.5 * line, color));
            offset += 1.0;
        }
    } else if flags.contains(Flags::DOTTED) || flags.contains(Flags::DASHED) {
        let dash = if flags.contains(Flags::DOTTED) {
            line
        } else {
            (width / 3.0).round().max(1.0)
        };
        let mut offset = 0.0;
        while offset < width {
            let length = dash.min(width - offset);
            out.push(solid(x + offset, base, length, line, color));
            offset += 2.0 * dash;
        }
    } else {
        out.push(solid(x, base, width, line, color));
    }
}

fn scene_target(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    width: u32,
    height: u32,
) -> (wgpu::TextureView, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SCENE,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    });
    (view, group)
}

fn solid(x: f32, y: f32, w: f32, h: f32, color: Rgba) -> Instance {
    Instance {
        rect: [x, y, w, h],
        source: [0.0; 2],
        color,
        kind: SOLID,
    }
}

fn clip(instance: &mut Instance, top: f32, bottom: f32) {
    let [_, y, _, height] = instance.rect;
    let start = y.max(top);
    instance.source[1] += start - y;
    instance.rect[1] = start;
    instance.rect[3] = ((y + height).min(bottom) - start).max(0.0);
}

fn instance_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("instances"),
        size: (count * size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Renderer {
    pub fn for_window(
        event_loop: &dyn ActiveEventLoop,
        window: Arc<dyn Window>,
        settings: Settings,
    ) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone())?;
        let (adapter, device, queue) = open_device(&instance, Some(&surface))?;
        let size = window.surface_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or(RenderError::Unsupported)?;
        let capabilities = surface.get_capabilities(&adapter);
        let plain = |format: &wgpu::TextureFormat| {
            matches!(
                format,
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
            )
        };
        if let Some(format) = capabilities.formats.into_iter().find(plain) {
            config.format = format;
        }
        let premultiplied = wgpu::CompositeAlphaMode::PreMultiplied;
        if capabilities.alpha_modes.contains(&premultiplied) {
            config.alpha_mode = premultiplied;
        }
        config.desired_maximum_frame_latency = 1;
        surface.configure(&device, &config);
        let scale = window.scale_factor() as f32;
        let output = Output::Window {
            instance,
            surface,
            window,
        };
        Ok(Self::new(output, device, queue, config, scale, settings))
    }

    #[cfg_attr(not(feature = "tty"), allow(dead_code))]
    pub fn for_console(gpu: &Gpu, width: u32, height: u32, scale: f32, settings: Settings) -> Self {
        let Gpu { device, queue } = gpu.clone();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: PLAIN,
            color_space: Default::default(),
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: Vec::new(),
        };
        let output = memory_output(&device, width, height);
        Self::new(output, device, queue, config, scale, settings)
    }

    fn new(
        output: Output,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        scale: f32,
        settings: Settings,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cells"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/cells.wgsl").into()),
        });
        let attributes =
            wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x2, 2 => Unorm8x4, 3 => Uint32];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cells"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/present.wgsl").into()),
        });
        let encode = f64::from(u8::from(!config.format.is_srgb()));
        let present = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("encode", encode)],
                    ..Default::default()
                },
                targets: &[Some(config.format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let (scene, scene_group) = scene_target(&device, &present, config.width, config.height);
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screen"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyphs"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cells"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let pictures = Pictures::new(&device, SCENE);
        let trail = Trail::new(&device, SCENE);
        let font = &settings.config.font;
        let fonts = Fonts::new(&font.family, font.size * POINT * scale, font.line_height);
        Self {
            present,
            scene,
            scene_group,
            background: settings.theme.background,
            settings,
            zoom: 1.0,
            buffer: instance_buffer(&device, 16 * 1024),
            output,
            device,
            queue,
            config,
            pipeline,
            bind_group,
            uniforms,
            atlas,
            instances: Vec::new(),
            glyphs_from: 0,
            status_from: 0,
            buttons: Vec::new(),
            pictures,
            trail,
            fonts,
            scale,
        }
    }

    fn padding(&self) -> f32 {
        (self.settings.config.window.padding * self.scale).round()
    }

    fn status_height(&self) -> f32 {
        self.fonts.cell.1 as f32 + 2.0 * (2.0 * self.scale).round()
    }

    fn reserved(&self) -> f32 {
        if self.settings.config.status.enabled {
            self.status_height()
        } else {
            0.0
        }
    }

    pub fn area(&self) -> Rect {
        let at_top = self.settings.config.status.position == Position::Top;
        let reserved = self.reserved();
        Rect {
            x: 0.0,
            y: if at_top { reserved } else { 0.0 },
            width: self.config.width as f32,
            height: (self.config.height as f32 - reserved).max(0.0),
        }
    }

    pub fn line(&self) -> f32 {
        self.scale.round().max(1.0)
    }

    pub fn cell_size(&self) -> (f32, f32) {
        (self.fonts.cell.0 as f32, self.fonts.cell.1 as f32)
    }

    pub fn tab_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = (x as f32, y as f32);
        let area = self.area();
        if y >= area.y && y < area.y + area.height {
            return None;
        }
        self.buttons
            .iter()
            .find(|button| (button.start..button.end).contains(&x))
            .map(|button| button.tab)
    }

    pub fn configure(&mut self, settings: Settings) {
        let changed = settings.config.font != self.settings.config.font;
        self.settings = settings;
        if changed {
            self.zoom = 1.0;
            let font = &self.settings.config.font;
            let size = font.size * POINT * self.scale;
            self.fonts.configure(&font.family, size, font.line_height);
        }
    }

    pub fn set_zoom(&mut self, factor: Option<f32>) {
        self.zoom = factor.map_or(1.0, |factor| (self.zoom * factor).clamp(0.3, 8.0));
        self.set_scale(self.scale);
    }

    pub fn grid_size(&self, area: Rect) -> GridSize {
        let (cw, ch) = self.fonts.cell;
        let inner = |total: f32| (total - 2.0 * self.padding()).max(0.0) as u32;
        let cols = (inner(area.width) / cw).clamp(1, 4096);
        let rows = (inner(area.height) / ch).clamp(1, 4096);
        GridSize {
            cols: cols as usize,
            rows: rows as usize,
            width: cols * cw,
            height: rows * ch,
        }
    }

    pub fn cell_at(&self, area: Rect, x: f64, y: f64) -> (usize, usize) {
        let size = self.grid_size(area);
        let (cw, ch) = self.fonts.cell;
        let index = |value: f64, origin: f32, cell: u32, count: usize| {
            let position = (value as f32 - origin).max(0.0) / cell as f32;
            (position as usize).min(count - 1)
        };
        (
            index(x, area.x + self.padding(), cw, size.cols),
            index(y, area.y + self.padding(), ch, size.rows),
        )
    }

    pub fn lines_outside(&self, area: Rect, y: f64) -> isize {
        let y = y as f32 - area.y - self.padding();
        let ch = self.fonts.cell.1 as f32;
        let bottom = self.grid_size(area).height as f32;
        if y < 0.0 {
            (-y / ch).ceil() as isize
        } else if y > bottom {
            -((y - bottom) / ch).ceil() as isize
        } else {
            0
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        match &mut self.output {
            Output::Window { surface, .. } => surface.configure(&self.device, &self.config),
            memory => *memory = memory_output(&self.device, width, height),
        }
        (self.scene, self.scene_group) = scene_target(&self.device, &self.present, width, height);
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.fonts
            .set_size(self.settings.config.font.size * POINT * scale * self.zoom);
    }

    pub fn build(&mut self, scene: &Scene) {
        self.collect(scene);
        if self.fonts.take_full() {
            self.collect(scene);
        }
        let mut views = Vec::new();
        for frame in scene.frames {
            let lines = self.lines(frame);
            let cell = self.cell_size();
            let (left, top) = self.origin(frame);
            let size = (frame.terminal.cols() as f32, frame.terminal.rows() as f32);
            let inside = [left, top, size.0 * cell.0, size.1 * cell.1];
            for mut view in frame.terminal.images_from(lines.first, lines.count, cell) {
                view.target[0] += left;
                view.target[1] += top - lines.shift;
                if lines.shift == 0.0 || view.clip(inside) {
                    views.push(view);
                }
            }
        }
        self.pictures.set(views);
    }

    fn origin(&self, frame: &Frame) -> (f32, f32) {
        let padding = self.padding();
        (frame.area.x + padding, frame.area.y + padding)
    }

    fn thickness(&self) -> f32 {
        (self.settings.config.cursor.thickness * self.scale)
            .round()
            .max(1.0)
    }

    fn lines(&self, frame: &Frame) -> Lines {
        let height = self.fonts.cell.1 as f32;
        let pixels = (frame.lag * height).round();
        let whole = (pixels / height).floor();
        let shift = pixels - whole * height;
        Lines {
            first: frame
                .terminal
                .view_top()
                .saturating_add_signed(whole as isize),
            count: frame.terminal.rows() + usize::from(shift > 0.0),
            shift,
        }
    }

    fn caret(&self, frame: &Frame) -> Option<Caret> {
        if let Some(vi) = frame.vi {
            let Point { line, col } = vi.cursor();
            let shape = CursorShape::Block;
            return Some(Caret { line, col, shape });
        }
        frame.terminal.cursor().map(|view| Caret {
            line: frame.terminal.view_top() + view.row,
            col: view.col,
            shape: view
                .shape
                .unwrap_or_else(|| self.settings.config.cursor.shape.into()),
        })
    }

    pub fn caret_rect(&self, frame: &Frame) -> Option<Rect> {
        let Caret { line, col, shape } = self.caret(frame)?;
        let lines = self.lines(frame);
        let row = line.checked_sub(lines.first)?;
        if row >= lines.count {
            return None;
        }
        let (cw, ch) = self.cell_size();
        let (left, top) = self.origin(frame);
        let cell = frame.terminal.line(line).and_then(|row| row.cells.get(col));
        let wide = cell.is_some_and(|cell| cell.flags.contains(Flags::WIDE));
        let whole = Rect {
            x: left + col as f32 * cw,
            y: top + row as f32 * ch - lines.shift,
            width: if wide { 2.0 * cw } else { cw },
            height: ch,
        };
        let thickness = self.thickness();
        Some(match shape {
            CursorShape::Block => whole,
            CursorShape::Bar => Rect {
                width: thickness,
                ..whole
            },
            CursorShape::Underline => Rect {
                y: whole.y + ch - thickness,
                height: thickness,
                ..whole
            },
        })
    }

    fn marks(&self, frame: &Frame, matches: &[(Point, Point)], line: usize) -> Vec<Mark> {
        let theme = &self.settings.theme;
        let mut marks = Vec::new();
        let mut add = |selection: Selection, foreground, background| {
            if let Some((first, last)) = selection.columns(frame.terminal, line) {
                let last = if selection.kind == SelectionKind::Block {
                    last
                } else {
                    last.min(frame.terminal.line(line).map_or(0, Row::used))
                };
                marks.push(Mark {
                    first,
                    last,
                    foreground,
                    background,
                });
            }
        };
        for (anchor, head) in matches {
            let current = frame.vi.is_some_and(|vi| vi.cursor() == *anchor);
            let (foreground, background) = if current {
                (
                    theme.current_match_foreground,
                    theme.current_match_background,
                )
            } else {
                (theme.match_foreground, theme.match_background)
            };
            let selection = Selection {
                kind: SelectionKind::Char,
                anchor: *anchor,
                head: *head,
            };
            add(selection, foreground, background);
        }
        if let Some(selection) = frame.selection {
            add(
                selection,
                theme.selection_foreground,
                theme.selection_background,
            );
        }
        marks
    }

    fn collect(&mut self, scene: &Scene) {
        self.instances.clear();
        self.buttons.clear();
        self.trail.set(None);
        let base = &self.settings.theme;
        self.background = match scene.frames {
            [only] => {
                let overrides = only.terminal.color_overrides();
                base.with_overrides(overrides).background
            }
            _ => base.background,
        };
        let mut glyphs = Vec::new();
        for frame in scene.frames {
            self.collect_frame(frame, &mut glyphs);
        }
        self.push_borders(&mut glyphs, scene);
        self.glyphs_from = self.instances.len();
        self.instances.append(&mut glyphs);
        self.status_from = self.instances.len();
        if let Some(status) = &scene.status {
            self.push_status(&mut glyphs, status);
            self.instances.append(&mut glyphs);
        }
    }

    fn push_borders(&self, out: &mut Vec<Instance>, scene: &Scene) {
        let theme = &self.settings.theme;
        let [r, g, b, _] = theme.status_muted;
        for divider in scene.dividers {
            let Rect {
                x,
                y,
                width,
                height,
            } = *divider;
            out.push(solid(x, y, width, height, [r, g, b, DIVIDER_ALPHA]));
        }
        if let Some(active) = scene.active {
            let line = self.line();
            let Rect {
                x,
                y,
                width,
                height,
            } = active.grown(line).within(&self.area());
            let color = theme.mode_insert;
            out.extend([
                solid(x, y, width, line, color),
                solid(x, y + height - line, width, line, color),
                solid(x, y + line, line, height - 2.0 * line, color),
                solid(x + width - line, y + line, line, height - 2.0 * line, color),
            ]);
        }
    }

    fn collect_frame(&mut self, frame: &Frame, glyphs: &mut Vec<Instance>) {
        let terminal = frame.terminal;
        let overrides = terminal.color_overrides();
        let theme = self.settings.theme.with_overrides(overrides);
        if theme.background != self.background {
            let Rect {
                x,
                y,
                width,
                height,
            } = frame.area;
            self.instances
                .push(solid(x, y, width, height, theme.background));
        }
        let (left, top) = self.origin(frame);
        let (cw, ch) = self.cell_size();
        let line = self.line();
        let thickness = self.thickness();
        let reverse = terminal.modes().reverse;
        let lines = self.lines(frame);
        let starts = (self.instances.len(), glyphs.len());
        let opacity = if frame.vi.is_some() {
            1.0
        } else {
            frame.cursor
        };
        let caret = self.caret(frame).filter(|_| opacity > 0.0);
        if let Some(corners) = frame.trail {
            let color = theme::faded(theme.cursor, opacity);
            self.trail.set(Some((corners, color)));
        }
        let matches = frame.vi.map_or_else(Vec::new, |vi| {
            vi.matches_from(terminal, lines.first, lines.count)
        });
        glyphs.reserve(terminal.cols() * lines.count);
        let blank = Cell::default();
        for (r, at) in (lines.first..lines.first + lines.count).enumerate() {
            let Some(row) = terminal.line(at) else {
                continue;
            };
            let y = top + r as f32 * ch - lines.shift;
            let hovered = frame.link.and_then(|link| link.columns(terminal, at));
            let marks = self.marks(frame, &matches, at);
            for c in 0..terminal.cols() {
                let cell = row.cells.get(c).unwrap_or(&blank);
                let x = left + c as f32 * cw;
                let mut fg = theme.resolve(cell.fg, theme.foreground, overrides);
                let mut bg = theme.resolve(cell.bg, theme.background, overrides);
                if cell.flags.contains(Flags::DIM) {
                    fg = theme::dim(fg);
                }
                if cell.flags.contains(Flags::INVERSE) != reverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let mut filled = bg != theme.background;
                for mark in &marks {
                    if (mark.first..=mark.last).contains(&c) {
                        (fg, bg) = (mark.foreground, mark.background);
                        filled = true;
                    }
                }
                let wide = cell.flags.contains(Flags::WIDE);
                let width = if wide { 2.0 * cw } else { cw };
                if filled && !cell.flags.contains(Flags::WIDE_SPACER) {
                    self.instances.push(solid(x, y, width, ch, bg));
                }
                if let Some(caret) = &caret
                    && (caret.col, caret.line) == (c, at)
                {
                    let color = theme::faded(theme.cursor, opacity);
                    match caret.shape {
                        CursorShape::Block if frame.focused => {
                            self.instances.push(solid(x, y, width, ch, color));
                            fg = theme::mixed(fg, theme.cursor_text, opacity);
                        }
                        CursorShape::Block => glyphs.extend([
                            solid(x, y, width, line, color),
                            solid(x, y + ch - line, width, line, color),
                            solid(x, y, line, ch, color),
                            solid(x + width - line, y, line, ch, color),
                        ]),
                        CursorShape::Bar => glyphs.push(solid(x, y, thickness, ch, color)),
                        CursorShape::Underline => {
                            glyphs.push(solid(x, y + ch - thickness, width, thickness, color));
                        }
                    }
                }
                if cell.flags.contains(Flags::HIDDEN) || cell.flags.contains(Flags::WIDE_SPACER) {
                    continue;
                }
                let linked = hovered.is_some_and(|(first, last)| (first..=last).contains(&c));
                if linked || cell.flags.intersects(Flags::UNDERLINES) {
                    let color = theme.resolve(cell.underline(), fg, overrides);
                    underline(glyphs, cell.flags, [x, y, width, ch], line, color);
                }
                if cell.flags.contains(Flags::OVERLINE) {
                    glyphs.push(solid(x, y, width, line, fg));
                }
                if cell.flags.contains(Flags::STRIKE) {
                    glyphs.push(solid(x, y + (ch * 0.55).round(), width, line, fg));
                }
                if cell.ch == PLACEHOLDER || (cell.ch == ' ' && cell.combining().is_empty()) {
                    continue;
                }
                self.push_glyph(glyphs, cell, x, y, fg);
            }
        }
        if lines.shift > 0.0 {
            let bottom = top + terminal.rows() as f32 * ch;
            let backgrounds = self.instances[starts.0..].iter_mut();
            for instance in backgrounds.chain(&mut glyphs[starts.1..]) {
                clip(instance, top, bottom);
            }
        }
        if frame.flash > 0.0 {
            let Rect {
                x,
                y,
                width,
                height,
            } = frame.area;
            let color = theme::faded(theme.foreground, frame.flash);
            glyphs.push(solid(x, y, width, height, color));
        }
    }

    fn push_glyph(&mut self, out: &mut Vec<Instance>, cell: &Cell, x: f32, y: f32, color: Rgba) {
        out.extend(self.fonts.glyph(cell).iter().map(|sprite| Instance {
            rect: [
                x + sprite.offset.0,
                y + sprite.offset.1,
                sprite.size.0 as f32,
                sprite.size.1 as f32,
            ],
            source: [sprite.source.0 as f32, sprite.source.1 as f32],
            color,
            kind: if sprite.colored { COLOR } else { MASK },
        }));
    }

    fn push_status(&mut self, out: &mut Vec<Instance>, status: &Status) {
        let config = &self.settings.config.status;
        let height = self.status_height();
        let at_top = config.enabled && config.position == Position::Top;
        let y = if at_top {
            0.0
        } else {
            self.config.height as f32 - height
        };
        let width = self.config.width as f32;
        out.push(solid(
            0.0,
            y,
            width,
            height,
            self.settings.theme.status_background,
        ));
        let cw = self.fonts.cell.0 as f32;
        let columns = |spans: &[Span]| -> usize {
            spans
                .iter()
                .flat_map(|span| span.text.chars())
                .map(|c| c.width().unwrap_or(0))
                .sum()
        };
        let total = (width / cw) as usize;
        let left = columns(&status.left);
        let mut right = status.right.as_slice();
        while !right.is_empty() && left + columns(right) > total {
            right = &right[1..];
        }
        let start = width - columns(right) as f32 * cw;
        self.push_spans(out, &status.left, 0.0, y, start);
        self.push_spans(out, right, start, y, width);
    }

    fn push_spans(
        &mut self,
        out: &mut Vec<Instance>,
        spans: &[Span],
        mut x: f32,
        y: f32,
        limit: f32,
    ) {
        let (cw, ch) = (self.fonts.cell.0 as f32, self.fonts.cell.1 as f32);
        let height = self.status_height();
        let baseline = y + ((height - ch) / 2.0).round();
        for span in spans {
            let start = x;
            for c in span.text.chars() {
                let advance = c.width().unwrap_or(0) as f32 * cw;
                if advance == 0.0 {
                    continue;
                }
                if x + advance > limit {
                    break;
                }
                if let Some(background) = span.background {
                    out.push(solid(x, y, advance, height, background));
                }
                if c != ' ' {
                    let mut cell = Cell::default();
                    cell.ch = c;
                    if span.bold {
                        cell.flags = Flags::BOLD;
                    }
                    self.push_glyph(out, &cell, x, baseline, span.color);
                }
                x += advance;
            }
            if let Some(tab) = span.tab {
                self.buttons.push(Button { start, end: x, tab });
            }
        }
    }

    fn background(&self) -> wgpu::Color {
        let transparent = self.config.alpha_mode == wgpu::CompositeAlphaMode::PreMultiplied;
        let alpha = if transparent {
            f64::from(self.settings.config.window.opacity)
        } else {
            1.0
        };
        let linear = |v: u8| theme::linear(v) * alpha;
        let [r, g, b, _] = self.background;
        wgpu::Color {
            r: linear(r),
            g: linear(g),
            b: linear(b),
            a: alpha,
        }
    }

    pub fn draw(&mut self) {
        let Some(frame) = self.next_frame() else {
            return;
        };
        let texture = match (&frame, &self.output) {
            (Some(frame), _) => &frame.texture,
            (None, Output::Memory { texture, .. }) => texture,
            _ => return,
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.paint(&view);
        if let Output::Memory { texture, buffer } = &self.output {
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(stride(self.config.width)),
                        rows_per_image: None,
                    },
                },
                texture.size(),
            );
        }
        self.queue.submit([encoder.finish()]);
        if let (Some(frame), Output::Window { window, .. }) = (frame, &self.output) {
            window.pre_present_notify();
            self.queue.present(frame);
        }
    }

    #[cfg_attr(not(feature = "tty"), allow(dead_code))]
    pub fn read(&self, copy: impl FnOnce(&[u8], usize)) -> bool {
        let Output::Memory { buffer, .. } = &self.output else {
            return false;
        };
        let ready = Arc::new(AtomicBool::new(false));
        let flag = ready.clone();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            flag.store(result.is_ok(), Ordering::Release);
        });
        let waited = self.device.poll(wgpu::PollType::wait_indefinitely());
        if waited.is_err() || !ready.load(Ordering::Acquire) {
            return false;
        }
        let copied = buffer
            .get_mapped_range(..)
            .map(|pixels| copy(&pixels, stride(self.config.width) as usize))
            .is_ok();
        buffer.unmap();
        copied
    }

    fn next_frame(&mut self) -> Option<Option<wgpu::SurfaceTexture>> {
        let Output::Window {
            instance,
            surface,
            window,
        } = &mut self.output
        else {
            return Some(None);
        };
        match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => return Some(Some(frame)),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                drop(frame);
                surface.configure(&self.device, &self.config);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                surface.configure(&self.device, &self.config);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                if let Ok(fresh) = instance.create_surface(window.clone()) {
                    *surface = fresh;
                    surface.configure(&self.device, &self.config);
                }
            }
            _ => {}
        }
        window.request_redraw();
        None
    }

    fn paint(&mut self, view: &wgpu::TextureView) -> wgpu::CommandEncoder {
        for upload in self.fonts.uploads.drain(..) {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: upload.origin.0,
                        y: upload.origin.1,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &upload.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * upload.size.0),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: upload.size.0,
                    height: upload.size.1,
                    depth_or_array_layers: 1,
                },
            );
        }
        let bytes: &[u8] = bytemuck::cast_slice(&self.instances);
        if bytes.len() as u64 > self.buffer.size() {
            self.buffer = instance_buffer(&self.device, self.instances.len().next_power_of_two());
        }
        self.queue.write_buffer(&self.buffer, 0, bytes);
        let screen = [
            self.config.width as f32,
            self.config.height as f32,
            ATLAS_SIZE as f32,
            ATLAS_SIZE as f32,
        ];
        self.queue
            .write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&screen));

        let size = (self.config.width as f32, self.config.height as f32);
        self.pictures.prepare(&self.device, &self.queue, size);
        self.trail.prepare(&self.queue, size);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("cells"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.background()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let ranges = [
                0..self.glyphs_from,
                self.glyphs_from..self.status_from,
                self.status_from..self.instances.len(),
            ];
            for (layer, range) in ranges.into_iter().enumerate() {
                self.pictures.draw(&mut pass, layer);
                if layer == 1 {
                    self.trail.draw(&mut pass);
                }
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, self.buffer.slice(..));
                pass.draw(0..4, range.start as u32..range.end as u32);
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.present);
            pass.set_bind_group(0, &self.scene_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder
    }
}
