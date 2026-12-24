use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use thiserror::Error;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;
use zestterm_vt::{CursorShape, Flags, Terminal};

use crate::font::{ATLAS_SIZE, Fonts};
use crate::pty::GridSize;
use crate::theme::{self, Rgb};

const PADDING: f32 = 6.0;
const FONT_SIZE: f32 = 15.0;
const SOLID: u32 = 0;
const MASK: u32 = 1;
const COLOR: u32 = 2;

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

pub struct Renderer {
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    atlas: wgpu::Texture,
    buffer: wgpu::Buffer,
    instances: Vec<Instance>,
    fonts: Fonts,
    scale: f32,
    window: Arc<dyn Window>,
}

fn solid(x: f32, y: f32, w: f32, h: f32, (r, g, b): Rgb) -> Instance {
    Instance {
        rect: [x, y, w, h],
        source: [0.0; 2],
        color: [r, g, b, 255],
        kind: SOLID,
    }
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
    pub fn new(
        event_loop: &dyn ActiveEventLoop,
        window: Arc<dyn Window>,
    ) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                ..Default::default()
            }))?;
        let size = window.surface_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or(RenderError::Unsupported)?;
        if let Some(format) = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(wgpu::TextureFormat::is_srgb)
        {
            config.format = format;
        }
        config.desired_maximum_frame_latency = 1;
        surface.configure(&device, &config);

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
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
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
        let scale = window.scale_factor() as f32;
        Ok(Self {
            buffer: instance_buffer(&device, 16 * 1024),
            instance,
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group,
            uniforms,
            atlas,
            instances: Vec::new(),
            fonts: Fonts::new(FONT_SIZE * scale),
            scale,
            window,
        })
    }

    fn padding(&self) -> f32 {
        (PADDING * self.scale).round()
    }

    pub fn grid_size(&self) -> GridSize {
        let (cw, ch) = self.fonts.cell;
        let inner = |total: u32| (total as f32 - 2.0 * self.padding()).max(0.0) as u32;
        let cols = (inner(self.config.width) / cw).clamp(1, 4096);
        let rows = (inner(self.config.height) / ch).clamp(1, 4096);
        GridSize {
            cols: cols as usize,
            rows: rows as usize,
            width: cols * cw,
            height: rows * ch,
        }
    }

    pub fn cell_at(&self, x: f64, y: f64) -> (usize, usize) {
        let size = self.grid_size();
        let (cw, ch) = self.fonts.cell;
        let index = |value: f64, cell: u32, count: usize| {
            let position = (value as f32 - self.padding()).max(0.0) / cell as f32;
            (position as usize).min(count - 1)
        };
        (index(x, cw, size.cols), index(y, ch, size.rows))
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.fonts.set_size(FONT_SIZE * scale);
    }

    pub fn build(&mut self, terminal: &Terminal, focused: bool) {
        self.collect(terminal, focused);
        if self.fonts.take_full() {
            self.collect(terminal, focused);
        }
    }

    fn collect(&mut self, terminal: &Terminal, focused: bool) {
        self.instances.clear();
        let padding = self.padding();
        let (cw, ch) = (self.fonts.cell.0 as f32, self.fonts.cell.1 as f32);
        let line = (self.scale).round().max(1.0);
        let reverse = terminal.modes().reverse;
        let cursor = terminal.cursor();
        let mut glyphs = Vec::with_capacity(terminal.cols() * terminal.rows());
        for (r, row) in terminal.visible_rows().enumerate() {
            let y = padding + r as f32 * ch;
            for (c, cell) in row.cells.iter().enumerate() {
                let x = padding + c as f32 * cw;
                let mut fg = theme::resolve(cell.fg, theme::FOREGROUND);
                let mut bg = theme::resolve(cell.bg, theme::BACKGROUND);
                if cell.flags.contains(Flags::DIM) {
                    fg = theme::dim(fg);
                }
                if cell.flags.contains(Flags::INVERSE) != reverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let wide = cell.flags.contains(Flags::WIDE);
                let width = if wide { 2.0 * cw } else { cw };
                if bg != theme::BACKGROUND && !cell.flags.contains(Flags::WIDE_SPACER) {
                    self.instances.push(solid(x, y, width, ch, bg));
                }
                if let Some(view) = cursor
                    && (view.col, view.row) == (c, r)
                {
                    let color = theme::FOREGROUND;
                    if !focused {
                        glyphs.extend([
                            solid(x, y, width, line, color),
                            solid(x, y + ch - line, width, line, color),
                            solid(x, y, line, ch, color),
                            solid(x + width - line, y, line, ch, color),
                        ]);
                    } else {
                        match view.shape {
                            CursorShape::Block => {
                                self.instances.push(solid(x, y, width, ch, color));
                                fg = theme::BACKGROUND;
                            }
                            CursorShape::Bar => {
                                glyphs.push(solid(x, y, 2.0 * line, ch, color));
                            }
                            CursorShape::Underline => {
                                glyphs.push(solid(
                                    x,
                                    y + ch - 2.0 * line,
                                    width,
                                    2.0 * line,
                                    color,
                                ));
                            }
                        }
                    }
                }
                if cell.flags.contains(Flags::HIDDEN) || cell.flags.contains(Flags::WIDE_SPACER) {
                    continue;
                }
                if cell.flags.contains(Flags::UNDERLINE) {
                    glyphs.push(solid(x, y + ch - 2.0 * line, width, line, fg));
                }
                if cell.flags.contains(Flags::STRIKE) {
                    glyphs.push(solid(x, y + (ch * 0.55).round(), width, line, fg));
                }
                if cell.ch == ' ' && cell.combining.is_none() {
                    continue;
                }
                for sprite in self.fonts.glyph(cell) {
                    glyphs.push(Instance {
                        rect: [
                            x + sprite.offset.0,
                            y + sprite.offset.1,
                            sprite.size.0 as f32,
                            sprite.size.1 as f32,
                        ],
                        source: [sprite.source.0 as f32, sprite.source.1 as f32],
                        color: [fg.0, fg.1, fg.2, 255],
                        kind: if sprite.colored { COLOR } else { MASK },
                    });
                }
            }
        }
        self.instances.append(&mut glyphs);
    }

    pub fn draw(&mut self) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                drop(frame);
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                if let Ok(surface) = self.instance.create_surface(self.window.clone()) {
                    self.surface = surface;
                    self.surface.configure(&self.device, &self.config);
                }
                self.window.request_redraw();
                return;
            }
            _ => {
                self.window.request_redraw();
                return;
            }
        };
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

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("cells"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(background()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.buffer.slice(..));
            pass.draw(0..4, 0..self.instances.len() as u32);
        }
        self.queue.submit([encoder.finish()]);
        self.window.pre_present_notify();
        self.queue.present(frame);
    }
}

fn background() -> wgpu::Color {
    let linear = |v: u8| {
        let c = f64::from(v) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = theme::BACKGROUND;
    wgpu::Color {
        r: linear(r),
        g: linear(g),
        b: linear(b),
        a: 1.0,
    }
}
