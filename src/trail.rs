use crate::animate::Corners;
use crate::theme::{Rgba, linear};

pub struct Trail {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    group: wgpu::BindGroup,
    shown: Option<(Corners, Rgba)>,
}

impl Trail {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("trail"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/trail.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("trail"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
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
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("trail"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("trail"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            uniforms,
            group,
            shown: None,
        }
    }

    pub fn set(&mut self, shown: Option<(Corners, Rgba)>) {
        self.shown = shown;
    }

    pub fn prepare(&self, queue: &wgpu::Queue, size: (f32, f32)) {
        let Some((corners, [r, g, b, a])) = self.shown else {
            return;
        };
        let [r, g, b] = [r, g, b].map(|v| linear(v) as f32);
        let values = [
            [corners[0], corners[1]],
            [corners[2], corners[3]],
            [[r, g], [b, f32::from(a) / 255.0]],
            [[size.0, size.1], [0.0; 2]],
        ];
        queue.write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&values));
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass) {
        if self.shown.is_some() {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.group, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}
