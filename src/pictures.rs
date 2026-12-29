use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use bytemuck::{Pod, Zeroable};
use half::f16;
use zestterm_vt::{ImageView, Pixels};

const UNUSED_FRAMES: u32 = 240;
const MEMORY: u64 = 256 * 1024 * 1024;
const UNDER_BACKGROUNDS: i32 = i32::MIN / 2;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Quad {
    rect: [f32; 4],
    source: [f32; 4],
}

static FADED: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let linear = linear_table();
    let mut faded = Vec::with_capacity(256 * 256);
    for alpha in 0..=255u8 {
        for value in &linear {
            faded.push(encoded(value * f32::from(alpha) / 255.0));
        }
    }
    faded
});

struct Loaded {
    group: wgpu::BindGroup,
    shrinks: bool,
    unused: u32,
    bytes: u64,
}

fn surplus(mut idle: Vec<(u32, u64, u64)>, mut used: u64) -> Vec<u64> {
    idle.sort_unstable_by_key(|(unused, ..)| std::cmp::Reverse(*unused));
    idle.into_iter()
        .take_while(|(_, _, bytes)| {
            let over = used > MEMORY;
            used = used.saturating_sub(*bytes);
            over
        })
        .map(|(_, serial, _)| serial)
        .collect()
}

pub struct Pictures {
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    buffer: wgpu::Buffer,
    loaded: HashMap<u64, Loaded>,
    views: Vec<ImageView>,
}

fn quad_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pictures"),
        size: (count * size_of::<Quad>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn layer(z: i32) -> usize {
    if z <= UNDER_BACKGROUNDS {
        0
    } else if z < 0 {
        1
    } else {
        2
    }
}

fn linear_table() -> Vec<f32> {
    (0..=255u8)
        .map(|v| {
            let c = f32::from(v) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect()
}

fn encoded(linear: f32) -> u8 {
    let c = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round() as u8
}

fn faded(data: &[u8]) -> Cow<'_, [u8]> {
    let pixels = data.as_chunks::<4>().0;
    if pixels.iter().all(|pixel| pixel[3] == 255) {
        return Cow::Borrowed(data);
    }
    let mut out = data.to_vec();
    for pixel in out.as_chunks_mut::<4>().0 {
        let [.., alpha] = *pixel;
        if alpha == 0 {
            *pixel = [0; 4];
        } else if alpha < 255 {
            let row = &FADED[usize::from(alpha) * 256..][..256];
            for channel in &mut pixel[..3] {
                *channel = row[usize::from(*channel)];
            }
        }
    }
    Cow::Owned(out)
}

fn shrinks(view: &ImageView) -> bool {
    let [_, _, width, height] = view.source;
    width > view.target[2] * 1.01 || height > view.target[3] * 1.01
}

fn premultiplied(pixels: &Pixels) -> Vec<[f16; 4]> {
    match pixels {
        Pixels::Srgb8(data) => {
            let table = linear_table();
            let opaque: Vec<f16> = table.iter().map(|v| f16::from_f32(*v)).collect();
            data.as_chunks::<4>()
                .0
                .iter()
                .map(|[r, g, b, a]| match a {
                    255 => {
                        let at = |v: &u8| opaque[usize::from(*v)];
                        [at(r), at(g), at(b), f16::ONE]
                    }
                    0 => [f16::ZERO; 4],
                    _ => {
                        let alpha = f32::from(*a) / 255.0;
                        let at = |v: &u8| f16::from_f32(table[usize::from(*v)] * alpha);
                        [at(r), at(g), at(b), f16::from_f32(alpha)]
                    }
                })
                .collect()
        }
        Pixels::LinearF16(data) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[r, g, b, a]| {
                let at = |v: &f16| f16::from_f32(v.to_f32() * a.to_f32());
                [at(r), at(g), at(b), *a]
            })
            .collect(),
    }
}

fn halved(pixels: &[[f16; 4]], width: usize, height: usize) -> (Vec<[f16; 4]>, usize, usize) {
    let (w, h) = ((width / 2).max(1), (height / 2).max(1));
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0.0f32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let column = (2 * x + dx).min(width - 1);
                let row = (2 * y + dy).min(height - 1);
                for (total, value) in sum.iter_mut().zip(pixels[row * width + column]) {
                    *total += value.to_f32();
                }
            }
            out.push(sum.map(|v| f16::from_f32(v / 4.0)));
        }
    }
    (out, w, h)
}

impl Pictures {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("picture"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/picture.wgsl").into()),
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("picture"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Quad>() as u64,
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
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            sampler,
            buffer: quad_buffer(device, 64),
            loaded: HashMap::new(),
            views: Vec::new(),
        }
    }

    pub fn set(&mut self, views: Vec<ImageView>) {
        self.views = views;
    }

    fn load(&self, device: &wgpu::Device, queue: &wgpu::Queue, view: &ImageView) -> Loaded {
        let shrinks = shrinks(view);
        let plain = match &view.pixels {
            Pixels::Srgb8(data) if !shrinks => Some(faded(data)),
            _ => None,
        };
        let levels = if shrinks {
            view.width.max(view.height).ilog2() + 1
        } else {
            1
        };
        let (format, depth) = match plain {
            Some(_) => (wgpu::TextureFormat::Rgba8UnormSrgb, 4),
            None => (wgpu::TextureFormat::Rgba16Float, 8),
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: wgpu::Extent3d {
                width: view.width,
                height: view.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let write = |level: u32, pixels: &[u8], width: usize, height: usize| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(depth * width as u32),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: width as u32,
                    height: height as u32,
                    depth_or_array_layers: 1,
                },
            );
            pixels.len() as u64
        };
        let (mut width, mut height) = (view.width as usize, view.height as usize);
        let mut bytes = 0;
        if let Some(pixels) = plain {
            bytes += write(0, &pixels, width, height);
        } else {
            let mut pixels = premultiplied(&view.pixels);
            for level in 0..levels {
                if level > 0 {
                    (pixels, width, height) = halved(&pixels, width, height);
                }
                bytes += write(level, bytemuck::cast_slice(&pixels), width, height);
            }
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("picture"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        Loaded {
            group,
            shrinks,
            unused: 0,
            bytes,
        }
    }

    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: (f32, f32)) {
        self.loaded.retain(|_, picture| {
            picture.unused += 1;
            picture.unused < UNUSED_FRAMES
        });
        let limit = device.limits().max_texture_dimension_2d;
        self.views
            .retain(|view| view.width <= limit && view.height <= limit);
        for index in 0..self.views.len() {
            let serial = self.views[index].serial;
            let shrinks = shrinks(&self.views[index]);
            if let Some(picture) = self.loaded.get_mut(&serial)
                && (picture.shrinks || !shrinks)
            {
                picture.unused = 0;
            } else {
                let picture = self.load(device, queue, &self.views[index]);
                self.loaded.insert(serial, picture);
            }
        }
        let used = self.loaded.values().map(|picture| picture.bytes).sum();
        if used > MEMORY {
            let idle = self.loaded.iter().filter(|(_, p)| p.unused > 0);
            let idle = idle.map(|(serial, p)| (p.unused, *serial, p.bytes));
            for serial in surplus(idle.collect(), used) {
                self.loaded.remove(&serial);
            }
        }
        let quads: Vec<Quad> = self
            .views
            .iter()
            .map(|view| {
                let [x, y, w, h] = view.target;
                let [sx, sy, sw, sh] = view.source;
                let (iw, ih) = (view.width as f32, view.height as f32);
                Quad {
                    rect: [
                        x / size.0 * 2.0 - 1.0,
                        1.0 - y / size.1 * 2.0,
                        w / size.0 * 2.0,
                        -h / size.1 * 2.0,
                    ],
                    source: [sx / iw, sy / ih, sw / iw, sh / ih],
                }
            })
            .collect();
        if quads.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&quads);
        if bytes.len() as u64 > self.buffer.size() {
            self.buffer = quad_buffer(device, quads.len().next_power_of_two());
        }
        queue.write_buffer(&self.buffer, 0, bytes);
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass, wanted: usize) {
        let mut ready = false;
        for (index, view) in self.views.iter().enumerate() {
            if layer(view.z) != wanted {
                continue;
            }
            let Some(picture) = self.loaded.get(&view.serial) else {
                continue;
            };
            if !ready {
                pass.set_pipeline(&self.pipeline);
                pass.set_vertex_buffer(0, self.buffer.slice(..));
                ready = true;
            }
            pass.set_bind_group(0, &picture.group, &[]);
            pass.draw(0..4, index as u32..index as u32 + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fading_matches_the_linear_light_of_the_deep_path() {
        let data: Vec<u8> = (0..=255u8)
            .flat_map(|a| [[250, 120, 3, a], [a, 255 - a, 77, 180]].concat())
            .collect();
        let linear = linear_table();
        let deep = premultiplied(&Pixels::Srgb8(data.clone().into()));
        for (plain, deep) in faded(&data).as_chunks::<4>().0.iter().zip(deep) {
            for channel in 0..3 {
                let light = linear[usize::from(plain[channel])];
                assert!((light - deep[channel].to_f32()).abs() < 0.005);
            }
            assert!((f32::from(plain[3]) / 255.0 - deep[3].to_f32()).abs() < 0.001);
        }
        let opaque = [9, 8, 7, 255].repeat(3);
        assert_eq!(faded(&opaque)[..], opaque);
    }

    #[test]
    fn the_longest_unused_pictures_make_room() {
        let third = MEMORY / 3;
        let idle = vec![(1, 10, third), (9, 20, third), (4, 30, third)];
        assert_eq!(surplus(idle.clone(), MEMORY), []);
        assert_eq!(surplus(idle.clone(), MEMORY + 1), [20]);
        assert_eq!(surplus(idle, MEMORY + third + 9), [20, 30]);
    }
}
