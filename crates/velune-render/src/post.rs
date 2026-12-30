//! Offscreen targets and the fullscreen passes: ambient occlusion, bloom, depth of field, composite.

use bytemuck::{Pod, Zeroable};

use crate::{DEPTH, texture};

pub(crate) const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const Z: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const AO: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
const BLOOM_LEVELS: usize = 5;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub(crate) struct Params {
    /// tan of half the field of view (x, y), orthographic flag, occlusion radius in metres.
    pub view: [f32; 4],
    /// bloom strength, exposure, focus distance, blur radius in pixels per unit of defocus.
    pub fx: [f32; 4],
    /// encode sRGB, occlusion samples, depth of field on, occlusion strength.
    pub more: [f32; 4],
}

pub(crate) struct Targets {
    pub size: (u32, u32),
    pub samples: u32,
    pub effects: bool,
    /// Depth of the scene pass, shared with the overlays drawn over the composite.
    pub depth: wgpu::TextureView,
    pub hdr: Option<Hdr>,
}

pub(crate) struct Hdr {
    /// Multisampled scene and final targets.
    pub msaa: Option<(wgpu::TextureView, wgpu::TextureView)>,
    pub resolved: wgpu::TextureView,
    pub z: wgpu::TextureView,
    pub z_depth: wgpu::TextureView,
    ao_raw: wgpu::TextureView,
    pub ao: wgpu::TextureView,
    bloom: Vec<wgpu::TextureView>,
    dof: wgpu::TextureView,
    /// Bindings for effects: how far away things are behind them.
    pub near: Option<wgpu::BindGroup>,
    /// The scene as liquids see it behind them, with its bindings; made when the first one is drawn.
    pub behind: Option<(wgpu::TextureView, wgpu::BindGroup)>,
}

impl Targets {
    pub fn new(device: &wgpu::Device, size: (u32, u32), format: wgpu::TextureFormat, effects: bool, samples: u32) -> Self {
        use wgpu::TextureUsages as U;
        let attach = U::RENDER_ATTACHMENT;
        let sampled = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let level = |i: u32| ((size.0 >> i).max(1), (size.1 >> i).max(1));
        let hdr = effects.then(|| Hdr {
            msaa: (samples > 1).then(|| (texture(device, size, HDR, samples, attach), texture(device, size, format, samples, attach))),
            resolved: texture(device, size, HDR, 1, sampled | U::COPY_SRC),
            z: texture(device, level(1), Z, 1, sampled),
            z_depth: texture(device, level(1), DEPTH, 1, attach),
            ao_raw: texture(device, level(1), AO, 1, sampled),
            ao: texture(device, level(1), AO, 1, sampled),
            bloom: (1..=BLOOM_LEVELS as u32).map(|i| texture(device, level(i), HDR, 1, sampled)).collect(),
            dof: texture(device, level(1), HDR, 1, sampled),
            near: None,
            behind: None,
        });
        Targets { size, samples, effects, depth: texture(device, size, DEPTH, samples, attach), hdr }
    }
}

pub(crate) struct Post {
    layout: wgpu::BindGroupLayout,
    pub params: wgpu::Buffer,
    sampler: wgpu::Sampler,
    dummy: wgpu::TextureView,
    dummy_z: wgpu::TextureView,
    ao: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    bright: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    dof: wgpu::RenderPipeline,
    /// Single sampled and 4x.
    pub composite: [wgpu::RenderPipeline; 2],
    /// Straight to the picture, when no lines go over it.
    pub last: wgpu::RenderPipeline,
}

impl Post {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        use wgpu::BindingType as B;
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None };
        let tex = |filterable| B::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                entry(0, B::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, tex(true)),
                entry(2, tex(true)),
                entry(3, tex(true)),
                entry(4, tex(false)),
                entry(5, B::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("post.wgsl"));
        let pipeline = |fs: &str, format, blend, depth: bool, count| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: depth.then(|| wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        };
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let usage = wgpu::TextureUsages::TEXTURE_BINDING;
        Post {
            params,
            sampler,
            dummy: texture(device, (1, 1), AO, 1, usage),
            dummy_z: texture(device, (1, 1), Z, 1, usage),
            ao: pipeline("fs_ao", AO, None, false, 1),
            blur: pipeline("fs_blur", AO, None, false, 1),
            bright: pipeline("fs_bright", HDR, None, false, 1),
            down: pipeline("fs_down", HDR, None, false, 1),
            up: pipeline("fs_up", HDR, Some(add), false, 1),
            dof: pipeline("fs_dof", HDR, None, false, 1),
            composite: [1, 4].map(|n| pipeline("fs_composite", format, None, true, n)),
            last: pipeline("fs_composite", format, None, false, 1),
            layout,
        }
    }

    fn bind(&self, device: &wgpu::Device, t: [Option<&wgpu::TextureView>; 3], z: Option<&wgpu::TextureView>) -> wgpu::BindGroup {
        let view = |binding, v| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(v) };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                view(1, t[0].unwrap_or(&self.dummy)),
                view(2, t[1].unwrap_or(&self.dummy)),
                view(3, t[2].unwrap_or(&self.dummy)),
                view(4, z.unwrap_or(&self.dummy_z)),
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }

    fn pass(&self, encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, target: &wgpu::TextureView, bind: &wgpu::BindGroup, load: bool) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if load { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) },
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Occlusion from the half resolution depth, then a blur that keeps edges.
    pub fn occlusion(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, t: &Hdr) {
        let raw = self.bind(device, [None; 3], Some(&t.z));
        self.pass(encoder, &self.ao, &t.ao_raw, &raw, false);
        let blur = self.bind(device, [Some(&t.ao_raw), None, None], Some(&t.z));
        self.pass(encoder, &self.blur, &t.ao, &blur, false);
    }

    /// Bloom and depth of field; returns the bindings of the composite.
    pub fn effects(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, t: &Hdr, bloom: bool, dof: bool) -> wgpu::BindGroup {
        if bloom {
            let mut from = &t.resolved;
            for (i, to) in t.bloom.iter().enumerate() {
                let bind = self.bind(device, [Some(from), None, None], None);
                self.pass(encoder, if i == 0 { &self.bright } else { &self.down }, to, &bind, false);
                from = to;
            }
            for i in (0..t.bloom.len() - 1).rev() {
                let bind = self.bind(device, [Some(&t.bloom[i + 1]), None, None], None);
                self.pass(encoder, &self.up, &t.bloom[i], &bind, true);
            }
        }
        if dof {
            let bind = self.bind(device, [Some(&t.resolved), None, None], None);
            self.pass(encoder, &self.dof, &t.dof, &bind, false);
        }
        self.bind(device, [Some(&t.resolved), bloom.then_some(&t.bloom[0]), dof.then_some(&t.dof)], None)
    }
}
