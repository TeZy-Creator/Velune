//! Bind group layouts, samplers and the pipelines that draw the scene and its overlays.

use crate::{DEPTH, effects::Particle, mesh::Vertex, post::HDR};

pub(crate) struct Layouts {
    pub globals: wgpu::BindGroupLayout,
    /// Uniform blocks with dynamic offsets: the object and its bones.
    pub object: wgpu::BindGroupLayout,
    /// The matrix of one shadow map.
    pub light: wgpu::BindGroupLayout,
    scene: wgpu::BindGroupLayout,
    /// What liquids read: the picture behind them and its depth.
    behind: wgpu::BindGroupLayout,
    refract: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    main: wgpu::PipelineLayout,
    /// Overlays read no textures.
    plain: wgpu::PipelineLayout,
    lit: wgpu::PipelineLayout,
    /// Without and with bones.
    pub shadow: Pair,
    pub prepass: Pair,
}

/// The same pipeline without and with bones. The second one is only built when something has bones.
pub(crate) struct Pair {
    pub plain: wgpu::RenderPipeline,
    pub skin: Option<wgpu::RenderPipeline>,
}

pub(crate) struct Set {
    pub opaque: Pair,
    pub back: Pair,
    pub front: Pair,
    pub sky: wgpu::RenderPipeline,
    pub ghost: Pair,
    pub flat: Pair,
    pub line: wgpu::RenderPipeline,
    pub grid: wgpu::RenderPipeline,
    /// Refracting surfaces; built when the first one is drawn.
    pub water: Option<Pair>,
    /// Fire, smoke, rain; built when the first one is drawn.
    pub effects: Option<wgpu::RenderPipeline>,
}

struct Kind<'a> {
    vs: &'a str,
    fs: Option<&'a str>,
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    cull: Option<wgpu::Face>,
    write: bool,
    target: wgpu::ColorTargetState,
    samples: u32,
}

const MESH_ATTRS: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm16x2];

const SKIN_ATTRS: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![2 => Uint8x4, 3 => Unorm8x4];

/// The second buffer only exists for meshes with bones.
fn mesh_buffers() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    let layout = |array_stride, attributes| Some(wgpu::VertexBufferLayout { array_stride, step_mode: wgpu::VertexStepMode::Vertex, attributes });
    [layout(size_of::<Vertex>() as u64, &MESH_ATTRS), layout(8, &SKIN_ATTRS)]
}

fn build(device: &wgpu::Device, shader: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout, k: Kind) -> wgpu::RenderPipeline {
    let shadow = k.fs.is_none();
    let targets = [Some(k.target)];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(k.vs),
        layout: Some(layout),
        vertex: wgpu::VertexState { module: shader, entry_point: Some(k.vs), compilation_options: Default::default(), buffers: k.buffers },
        primitive: wgpu::PrimitiveState { cull_mode: k.cull, ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(k.write),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: if shadow { wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 } } else { Default::default() },
        }),
        multisample: wgpu::MultisampleState { count: k.samples, ..Default::default() },
        fragment: k.fs.map(|fs| wgpu::FragmentState {
            module: shader,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn target(format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, write_mask: wgpu::ColorWrites) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState { format, blend, write_mask }
}

impl Layouts {
    pub fn new(device: &wgpu::Device) -> Self {
        use wgpu::{BindingType as B, ShaderStages as S};
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries })
        };
        let uniform = |dynamic| B::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: None };
        let tex = |sample_type, view_dimension| B::Texture { sample_type, view_dimension, multisampled: false };
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let (flat, array) = (wgpu::TextureViewDimension::D2, wgpu::TextureViewDimension::D2Array);
        let globals = layout(&[entry(0, S::VERTEX_FRAGMENT, uniform(false))]);
        let object = layout(&[entry(0, S::VERTEX_FRAGMENT, uniform(true)), entry(1, S::VERTEX, uniform(true))]);
        let light = layout(&[entry(0, S::VERTEX, uniform(true))]);
        let scene = layout(&[
            entry(0, S::FRAGMENT, tex(wgpu::TextureSampleType::Depth, flat)),
            entry(1, S::FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Comparison)),
            entry(2, S::FRAGMENT, tex(float, flat)),
            entry(3, S::FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Filtering)),
            entry(4, S::FRAGMENT, tex(float, array)),
            entry(5, S::FRAGMENT, tex(float, array)),
            entry(6, S::FRAGMENT, B::Sampler(wgpu::SamplerBindingType::Filtering)),
        ]);
        let pipeline_layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: groups, immediate_size: 0 })
        };
        let main = pipeline_layout(&[Some(&globals), Some(&object), Some(&scene)]);
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let plain = pipeline_layout(&[Some(&globals), Some(&object)]);
        let behind = layout(&[
            entry(0, S::FRAGMENT, tex(float, flat)),
            entry(1, S::FRAGMENT, tex(wgpu::TextureSampleType::Float { filterable: false }, flat)),
        ]);
        let refract = pipeline_layout(&[Some(&globals), Some(&object), Some(&scene), Some(&behind)]);
        let lit = pipeline_layout(&[Some(&light), Some(&object)]);
        let shadow = depth_only(device, &shader, &lit, "vs_shadow", None);
        let prepass = depth_only(device, &shader, &plain, "vs_mesh", Some("fs_depth"));
        let pair = |plain| Pair { plain, skin: None };
        Layouts { globals, object, light, scene, behind, refract, shader, main, plain, lit, shadow: pair(shadow), prepass: pair(prepass) }
    }

    pub fn bind_behind(&self, device: &wgpu::Device, colour: &wgpu::TextureView, z: &wgpu::TextureView) -> wgpu::BindGroup {
        let view = |binding, v| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(v) };
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.behind, entries: &[view(0, colour), view(1, z)] })
    }

    /// Builds what meshes with bones need.
    pub fn skin(&mut self, device: &wgpu::Device) {
        let (shader, lit, plain) = (&self.shader, &self.lit, &self.plain);
        self.shadow.skin.get_or_insert_with(|| depth_only(device, shader, lit, "vs_shadow_skin", None));
        self.prepass.skin.get_or_insert_with(|| depth_only(device, shader, plain, "vs_skin", Some("fs_depth")));
    }
}

fn depth_only(device: &wgpu::Device, shader: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout, vs: &str, fs: Option<&str>) -> wgpu::RenderPipeline {
    let buffers = mesh_buffers();
    let buffers = if vs.ends_with("_skin") { &buffers[..] } else { &buffers[..1] };
    let target = target(wgpu::TextureFormat::R32Float, None, wgpu::ColorWrites::ALL);
    build(device, shader, layout, Kind { vs, fs, buffers, cull: None, write: true, target, samples: 1 })
}

impl Set {
    /// `hdr`: the scene goes into a float target and the overlays over the composite.
    pub fn new(device: &wgpu::Device, l: &Layouts, format: wgpu::TextureFormat, hdr: bool, samples: u32) -> Self {
        let [opaque, back, front, ghost, flat] = Self::faces(device, l, format, hdr, samples, false);
        let pair = |plain| Pair { plain, skin: None };
        let scene_format = if hdr { HDR } else { format };
        let pipeline = |vs, fs, buffers: &[Option<wgpu::VertexBufferLayout>], cull, write, target| {
            build(device, &l.shader, &l.main, Kind { vs, fs: Some(fs), buffers, cull, write, target, samples })
        };
        let overlay = |vs, fs, buffers: &[Option<wgpu::VertexBufferLayout>], target| {
            build(device, &l.shader, &l.plain, Kind { vs, fs: Some(fs), buffers, cull: None, write: false, target, samples })
        };
        let line_attrs = [(8, 0), (20, 1)].map(|(offset, shader_location)| wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset,
            shader_location,
        });
        let line = [Some(wgpu::VertexBufferLayout { array_stride: 32, step_mode: wgpu::VertexStepMode::Instance, attributes: &line_attrs })];
        let solid = target(scene_format, None, wgpu::ColorWrites::ALL);
        let over = target(format, Some(wgpu::BlendState::ALPHA_BLENDING), wgpu::ColorWrites::ALL);
        Set {
            opaque: pair(opaque),
            back: pair(back),
            front: pair(front),
            sky: pipeline("vs_sky", "fs_sky", &[], None, false, solid),
            ghost: pair(ghost),
            flat: pair(flat),
            line: overlay("vs_line", "fs_line", &line, over.clone()),
            grid: overlay("vs_grid", "fs_grid", &[], over),
            water: None,
            effects: None,
        }
    }

    /// Opaque, back and front of glass, ghost, highlight: everything that draws triangles of a mesh.
    fn faces(device: &wgpu::Device, l: &Layouts, format: wgpu::TextureFormat, hdr: bool, samples: u32, skin: bool) -> [wgpu::RenderPipeline; 5] {
        let buffers = mesh_buffers();
        let (vs, buffers) = if skin { ("vs_skin", &buffers[..]) } else { ("vs_mesh", &buffers[..1]) };
        let surface = match (hdr, skin) {
            (true, false) => "fs_surface",
            (true, true) => "fs_surface_skin",
            (false, false) => "fs_low",
            (false, true) => "fs_low_skin",
        };
        let scene_format = if hdr { HDR } else { format };
        // Alpha of the float target holds depth, which glass must not overwrite.
        let writes = if hdr { wgpu::ColorWrites::COLOR } else { wgpu::ColorWrites::ALL };
        let glass = target(scene_format, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), writes);
        let over = target(format, Some(wgpu::BlendState::ALPHA_BLENDING), wgpu::ColorWrites::ALL);
        let make = |layout, fs: &str, cull, write, target| {
            build(device, &l.shader, layout, Kind { vs, fs: Some(fs), buffers, cull, write, target, samples })
        };
        [
            make(&l.main, surface, None, true, target(scene_format, None, wgpu::ColorWrites::ALL)),
            make(&l.main, surface, Some(wgpu::Face::Front), false, glass.clone()),
            make(&l.main, surface, Some(wgpu::Face::Back), false, glass),
            make(&l.plain, "fs_ghost", None, false, over.clone()),
            make(&l.plain, "fs_flat", None, false, over),
        ]
    }

    /// Liquids replace what they cover, having read it, so they write depth like opaque surfaces.
    /// Nothing is culled: depth keeps the nearest side, however the mesh is mirrored.
    pub fn water(&mut self, device: &wgpu::Device, l: &Layouts, bends: bool, samples: u32) {
        let make = |vs, fs, buffers: &[Option<wgpu::VertexBufferLayout>]| {
            let target = target(HDR, None, wgpu::ColorWrites::ALL);
            build(device, &l.shader, &l.refract, Kind { vs, fs: Some(fs), buffers, cull: None, write: true, target, samples })
        };
        let water = self.water.get_or_insert_with(|| Pair { plain: make("vs_mesh", "fs_water", &mesh_buffers()[..1]), skin: None });
        if bends {
            water.skin.get_or_insert_with(|| make("vs_skin", "fs_water_skin", &mesh_buffers()));
        }
    }

    /// Light and smoke in one go: a particle adds its colour and hides as much as its alpha says.
    pub fn effects(&mut self, device: &wgpu::Device, l: &Layouts, format: wgpu::TextureFormat, hdr: bool, samples: u32) {
        self.effects.get_or_insert_with(|| {
            let attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];
            let layout = wgpu::VertexBufferLayout { array_stride: size_of::<Particle>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &attributes };
            let (fs, layout_of, format, writes) = if hdr { ("fs_effect", &l.refract, HDR, wgpu::ColorWrites::COLOR) } else { ("fs_effect_low", &l.main, format, wgpu::ColorWrites::ALL) };
            let target = target(format, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), writes);
            build(device, &l.shader, layout_of, Kind { vs: "vs_effect", fs: Some(fs), buffers: &[Some(layout)], cull: None, write: false, target, samples })
        });
    }

    pub fn skin(&mut self, device: &wgpu::Device, l: &Layouts, format: wgpu::TextureFormat, hdr: bool, samples: u32) {
        if self.opaque.skin.is_none() {
            let [a, b, c, d, e] = Self::faces(device, l, format, hdr, samples, true);
            let pairs = [&mut self.opaque, &mut self.back, &mut self.front, &mut self.ghost, &mut self.flat];
            pairs.into_iter().zip([a, b, c, d, e]).for_each(|(p, s)| p.skin = Some(s));
        }
    }
}

pub(crate) struct Samplers {
    compare: wgpu::Sampler,
    linear: wgpu::Sampler,
    repeat: wgpu::Sampler,
    /// Whether the current scene bind group reads the occlusion texture.
    pub bound_ao: bool,
}

impl Samplers {
    pub fn new(device: &wgpu::Device) -> Self {
        let linear = wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        };
        Samplers {
            compare: device.create_sampler(&wgpu::SamplerDescriptor { compare: Some(wgpu::CompareFunction::LessEqual), ..linear.clone() }),
            linear: device.create_sampler(&linear),
            // Anisotropy keeps floors from blurring or shimmering at grazing angles.
            repeat: device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: 8,
                ..linear
            }),
            bound_ao: false,
        }
    }

    pub fn bind(
        &self,
        device: &wgpu::Device,
        layouts: &Layouts,
        shadow: &wgpu::TextureView,
        ao: &wgpu::TextureView,
        [patterns, images]: [&wgpu::TextureView; 2],
    ) -> wgpu::BindGroup {
        let view = |binding, v| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(v) };
        let sampler = |binding, s| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::Sampler(s) };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layouts.scene,
            entries: &[
                view(0, shadow),
                sampler(1, &self.compare),
                view(2, ao),
                sampler(3, &self.linear),
                view(4, patterns),
                view(5, images),
                sampler(6, &self.repeat),
            ],
        })
    }
}
