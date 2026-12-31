//! Velune's renderer: the same wgpu code draws headless PNG pixels for agents and the browser viewport.

mod clip;
mod effects;
mod mesh;
mod pick;
mod pipelines;
mod post;
mod scene;
mod shadow;
mod textures;
#[cfg(not(target_arch = "wasm32"))]
mod headless;
#[cfg(target_arch = "wasm32")]
mod web;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::OnceLock;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};

#[cfg(not(target_arch = "wasm32"))]
pub use headless::Headless;
pub use clip::Clip;
pub use effects::{Effect, EffectKind};
pub use mesh::{Edge, Group, MeshData, Vertex};
pub use pick::{Hit, Mesh, pick};
pub use scene::*;
#[cfg(target_arch = "wasm32")]
pub use web::Viewport;

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Uniform stride per draw; the largest dynamic offset alignment a device may ask for.
const STRIDE: usize = 256;
const MAX_LIGHTS: usize = 16;
pub(crate) const MAX_BONES: usize = 64;
/// Bytes for the bones of one object: three rows of a matrix each.
const BONES: usize = MAX_BONES * 48;

const ACCENT: Color = Color([0xff, 0x7a, 0x1a]);
const HOVER: Color = Color([0xff, 0xb0, 0x70]);

const MIRRORED: u32 = 1;
const NO_BACK_TINT: u32 = 2;
const WIRE: u32 = 4;
const DAMP: u32 = 8;

/// What a quality level costs.
struct Level {
    /// The scene goes to a float target first, for the effects applied over it.
    hdr: bool,
    samples: u32,
    shadow_size: u32,
    shadow_taps: u32,
    ao_samples: u32,
}

fn level(q: Quality) -> Level {
    let (hdr, samples, shadow_size, shadow_taps, ao_samples) = match q {
        Quality::Low => (false, 1, 1024, 1, 0),
        Quality::Medium => (true, 1, 1536, 4, 6),
        Quality::High => (true, 4, 2048, 8, 10),
    };
    Level { hdr, samples, shadow_size, shadow_taps, ao_samples }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GpuLight {
    pos_kind: [f32; 4],
    dir_range: [f32; 4],
    color_outer: [f32; 4],
    extra: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Zeroable, Pod)]
struct Globals {
    view_proj: [f32; 16],
    shadow: [[f32; 16]; shadow::SLOTS],
    shadow_rect: [[f32; 4]; shadow::SLOTS],
    shadow_offset: [f32; 4],
    eye: [f32; 4],
    back: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    sky: [f32; 4],
    horizon: [f32; 4],
    ground: [f32; 4],
    background: [f32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    misc: [f32; 4],
    viewport: [f32; 4],
    grid: [f32; 4],
    lights: [GpuLight; MAX_LIGHTS],
}

#[repr(C)]
#[derive(Clone, Copy, Zeroable, Pod)]
struct GpuObject {
    model: [f32; 16],
    normal: [f32; 16],
    color: [f32; 4],
    color2: [f32; 4],
    emissive: [f32; 4],
    params: [f32; 4],
    tex: [f32; 4],
    scale: [f32; 4],
}

/// One draw, kept until the scene changes.
struct Item {
    vertices: wgpu::Buffer,
    /// `None` for lines, which are instanced quads.
    indices: Option<(wgpu::Buffer, wgpu::IndexFormat)>,
    range: Range<u32>,
    offset: u32,
    bounds: Bounds,
    /// Weights, and where the bones start in their buffer.
    skin: Option<(wgpu::Buffer, u32)>,
}

#[derive(Default)]
struct Draws {
    opaque: Vec<Item>,
    transparent: Vec<Item>,
    /// Liquids: they read the picture behind them.
    refractive: Vec<Item>,
    casters: Vec<Item>,
    ghosts: Vec<Item>,
    edges: Vec<Item>,
    faces: Vec<Item>,
    lines: Vec<Item>,
    bounds: Option<Bounds>,
    caster_bounds: Option<Bounds>,
    bends: bool,
}

struct Overlay {
    object: String,
    /// Triangles of the object's mesh, or line instances.
    buffer: wgpu::Buffer,
    count: u32,
    lines: bool,
    color: [f32; 4],
    width: f32,
}

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub draws: u32,
    pub triangles: u32,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    layouts: pipelines::Layouts,
    /// One per quality, built when first used.
    sets: [Option<pipelines::Set>; 3],
    post: Option<post::Post>,
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    objects: Uniforms,
    clip: Option<Clip>,
    atlas: shadow::Atlas,
    shadow: shadow::Cache,
    samplers: pipelines::Samplers,
    textures: textures::Textures,
    white: wgpu::TextureView,
    /// Group 2 of the scene shader; `None` after one of its textures changed.
    scene_bind: Option<wgpu::BindGroup>,
    targets: Option<post::Targets>,
    meshes: HashMap<String, Mesh>,
    scene: Scene,
    highlight: Highlight,
    /// `None` when it has to be rebuilt.
    overlays: Option<Vec<Overlay>>,
    draws: Option<Draws>,
    /// Seconds that effects at rest have been going on.
    clock: f32,
    roofs: effects::Roofs,
    particles: Option<wgpu::Buffer>,
    quality: Option<Quality>,
    stats: Stats,
}

/// WebGL2-level limits, but with the adapter's real texture and buffer sizes.
fn device_descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
    let mut limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
    limits.max_buffer_size = adapter.limits().max_buffer_size;
    // The usual hint takes graphics memory in blocks of 256 MB.
    wgpu::DeviceDescriptor { required_limits: limits, memory_hints: wgpu::MemoryHints::MemoryUsage, ..Default::default() }
}

fn texture(device: &wgpu::Device, (width, height): (u32, u32), format: wgpu::TextureFormat, samples: u32, usage: wgpu::TextureUsages) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

fn buffer(device: &wgpu::Device, data: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (data.len() as u64).next_multiple_of(4).max(4),
        usage,
        mapped_at_creation: true,
    });
    if !data.is_empty() {
        buffer.get_mapped_range_mut(..data.len() as u64).expect("mapped at creation").copy_from_slice(data);
    }
    buffer.unmap();
    buffer
}

/// Uniform buffers addressed with dynamic offsets.
struct Uniforms {
    buffers: Vec<wgpu::Buffer>,
    bind: wgpu::BindGroup,
}

/// One buffer for each (bytes seen at once, size).
fn dynamic_uniforms(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, wanted: &[(usize, u64)]) -> Uniforms {
    let make = |&(_, size): &(usize, u64)| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let buffers: Vec<_> = wanted.iter().map(make).collect();
    let entries: Vec<_> = (0..wanted.len())
        .map(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &buffers[i], offset: 0, size: wgpu::BufferSize::new(wanted[i].0 as u64) }),
        })
        .collect();
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries });
    Uniforms { buffers, bind }
}

/// The HDR value which the tone mapping of the composite turns into `target`.
fn untonemap(target: [f32; 3], exposure: f32) -> [f32; 3] {
    let tonemap = |c: Vec3| {
        let into = glam::Mat3::from_cols_array(&[0.59719, 0.07600, 0.02840, 0.35458, 0.90834, 0.13383, 0.04823, 0.01566, 0.83777]);
        let out = glam::Mat3::from_cols_array(&[1.60475, -0.10208, -0.00327, -0.53108, 1.10813, -0.07276, -0.07367, -0.00605, 1.07602]);
        let x = into * (c * 1.5);
        let y = (x * (x + Vec3::splat(0.024_578_6)) - Vec3::splat(0.000_090_537)) / (x * (0.983729 * x + Vec3::splat(0.432_951)) + Vec3::splat(0.238081));
        (out * y).clamp(Vec3::ZERO, Vec3::ONE)
    };
    let want = Vec3::from(target).min(Vec3::splat(0.98));
    let mut c = want;
    for _ in 0..60 {
        let got = tonemap(c);
        let step = |i: usize| if got[i] > 1e-5 { (want[i] / got[i]).clamp(0.5, 2.0).powf(0.7) } else if want[i] > 0.0 { 2.0 } else { 0.5 };
        c = (c * Vec3::new(step(0), step(1), step(2))).min(Vec3::splat(30.0));
    }
    (c / exposure.max(1e-3)).into()
}

/// The six planes of a view volume, pointing inwards.
fn planes(m: Mat4) -> [Vec4; 6] {
    let [x, y, z, w] = [m.row(0), m.row(1), m.row(2), m.row(3)];
    [w + x, w - x, w + y, w - y, z, w - z]
}

fn visible(planes: &[Vec4; 6], (lo, hi): Bounds) -> bool {
    planes.iter().all(|p| {
        let n = p.truncate();
        n.dot(Vec3::select(n.cmpgt(Vec3::ZERO), hi, lo)) + p.w >= 0.0
    })
}

/// The items in view, sorted along `back`: nearest first for `order` 1, farthest first for -1.
fn seen<'a>(items: impl Iterator<Item = &'a Item>, order: f32, frustum: &[Vec4; 6], back: Vec3) -> Vec<&'a Item> {
    let mut list: Vec<(f32, &Item)> = items
        .filter(|i| visible(frustum, i.bounds))
        .map(|i| (order * -((i.bounds.0 + i.bounds.1) * 0.5).dot(back), i))
        .collect();
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    list.into_iter().map(|i| i.1).collect()
}

/// A number that sorts like `x`.
fn ordered(x: f32) -> i32 {
    let bits = x.to_bits() as i32;
    bits ^ (((bits >> 31) as u32) >> 1) as i32
}

/// Draws the visible items, skipping buffer changes that change nothing.
fn run<'a>(pass: &mut wgpu::RenderPass, plain: &wgpu::RenderPipeline, skin: Option<&wgpu::RenderPipeline>, objects: &wgpu::BindGroup, items: impl Iterator<Item = &'a Item>) {
    let mut bound: Option<&wgpu::Buffer> = None;
    let mut bends = None;
    for item in items {
        let pipeline = if item.skin.is_some() { skin.expect("built with the draw list") } else { plain };
        if bends != Some(item.skin.is_some()) {
            pass.set_pipeline(pipeline);
            bends = Some(item.skin.is_some());
        }
        pass.set_bind_group(1, objects, &[item.offset, item.skin.as_ref().map_or(0, |s| s.1)]);
        if bound != Some(&item.vertices) {
            pass.set_vertex_buffer(0, item.vertices.slice(..));
            if let Some((weights, _)) = &item.skin {
                pass.set_vertex_buffer(1, weights.slice(..));
            }
        }
        match &item.indices {
            Some((indices, format)) => {
                pass.set_index_buffer(indices.slice(..), *format);
                pass.draw_indexed(item.range.clone(), 0, 0..1);
            }
            None => pass.draw(0..6, item.range.clone()),
        }
        bound = Some(&item.vertices);
    }
}

impl Renderer {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, target_format: wgpu::TextureFormat) -> Self {
        let layouts = pipelines::Layouts::new(&device);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layouts.globals,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        let objects = dynamic_uniforms(&device, &layouts.object, &[(size_of::<GpuObject>(), 64 * STRIDE as u64), (BONES, BONES as u64)]);
        let white = texture(
            &device,
            (1, 1),
            wgpu::TextureFormat::R8Unorm,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &white,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        queue.submit([encoder.finish()]);
        Self {
            atlas: shadow::Atlas::new(&device, level(Quality::High).shadow_size),
            shadow: shadow::Cache::new(&device, &layouts.light),
            samplers: pipelines::Samplers::new(&device),
            textures: textures::Textures::new(&device),
            white,
            format: target_format,
            sets: [None, None, None],
            post: None,
            globals,
            globals_bind,
            objects,
            clip: None,
            scene_bind: None,
            targets: None,
            meshes: HashMap::new(),
            scene: Scene::default(),
            highlight: Highlight::default(),
            overlays: None,
            draws: None,
            clock: 0.0,
            roofs: Default::default(),
            particles: None,
            quality: None,
            stats: Stats::default(),
            layouts,
            device,
            queue,
        }
    }

    pub fn set_mesh(&mut self, key: &str, data: MeshData) {
        let bounds = data
            .vertices
            .iter()
            .fold(None, |b, v| pick::union(b, (Vec3::from(v.pos), Vec3::from(v.pos))));
        let mut bone_bounds = vec![];
        for (v, [bone, share]) in data.vertices.iter().zip(&data.skin) {
            for b in (0..4).filter(|&k| share[k] > 0).map(|k| bone[k] as usize) {
                if bone_bounds.len() <= b {
                    bone_bounds.resize(b + 1, None);
                }
                bone_bounds[b] = pick::union(bone_bounds[b], (v.pos.into(), v.pos.into()));
            }
        }
        let narrow: Vec<u16>;
        let (indices, index_format) = if data.vertices.len() <= 65535 {
            narrow = data.indices.iter().map(|&i| i as u16).collect();
            (bytemuck::cast_slice(&narrow), wgpu::IndexFormat::Uint16)
        } else {
            (bytemuck::cast_slice(&data.indices), wgpu::IndexFormat::Uint32)
        };
        // For a ball this is its diameter, for a stream about its width, however long it is.
        let thick = data.faces.is_empty().then(|| {
            let corner = |i: u32| Vec3::from(data.vertices[i as usize].pos);
            let (volume, area) = data.indices.as_chunks::<3>().0.iter().map(|t| t.map(corner)).fold((0.0, 1e-9), |(v, s), [a, b, c]| (v + a.dot(b.cross(c)) / 6.0, s + (b - a).cross(c - a).length() / 2.0));
            6.0 * volume.abs() / area
        });
        let mesh = Mesh {
            bounds,
            thick,
            vertex_buf: buffer(&self.device, bytemuck::cast_slice(&data.vertices), wgpu::BufferUsages::VERTEX),
            index_buf: buffer(&self.device, indices, wgpu::BufferUsages::INDEX),
            index_format,
            edge_buf: OnceLock::new(),
            skin_buf: (!data.skin.is_empty()).then(|| buffer(&self.device, bytemuck::cast_slice(&data.skin), wgpu::BufferUsages::VERTEX)),
            bone_bounds,
            data,
            bvh: OnceLock::new(),
            edge_map: OnceLock::new(),
            places: OnceLock::new(),
        };
        self.meshes.insert(key.to_owned(), mesh);
        self.changed();
    }

    pub fn corners(&self, key: &str, verts: &[u32]) -> Vec<f32> {
        let Some(m) = self.meshes.get(key) else { return vec![] };
        let of = m.places.get_or_init(|| m.data.source.iter().enumerate().map(|(i, &v)| (v, i as u32)).collect());
        verts.iter().filter_map(|v| of.get(v)).flat_map(|&i| m.data.vertices[i as usize].pos).collect()
    }

    pub fn has_mesh(&self, key: &str) -> bool {
        self.meshes.contains_key(key)
    }

    pub fn retain_meshes(&mut self, keys: &HashSet<String>) {
        let before = self.meshes.len();
        self.meshes.retain(|k, _| keys.contains(k));
        if self.meshes.len() != before {
            self.changed();
        }
    }

    /// Geometry or placement changed.
    fn changed(&mut self) {
        self.overlays = None;
        self.draws = None;
        self.shadow.drawn = None;
        self.roofs.clear();
    }

    pub fn set_scene(&mut self, scene: Scene) {
        self.scene = scene;
        self.clip = None;
        self.changed();
    }

    /// Updates one object's transform without resending the scene.
    pub fn set_matrix(&mut self, id: &str, matrix: [f32; 16]) {
        for o in self.scene.objects.iter_mut().filter(|o| o.id == id) {
            o.matrix = matrix;
        }
        for e in self.scene.effects.iter_mut().filter(|e| e.id == id) {
            e.matrix = matrix;
        }
        self.draws = None;
        self.shadow.drawn = None;
        self.roofs.clear();
    }

    /// Marks these objects as selected and no others.
    pub fn set_selected(&mut self, ids: &HashSet<String>) {
        self.scene.objects.iter_mut().for_each(|o| o.selected = ids.contains(&o.id));
        self.draws = None;
    }

    /// Shows an animation instead of a scene, until the next `set_scene`. Its meshes must be set before.
    pub fn set_clip(&mut self, clip: Clip) {
        self.scene = clip.scene(self.scene.options.clone());
        self.scene.options.edges = false;
        clip.apply(&mut self.scene, 0.0);
        self.clip = Some(clip);
        self.changed();
    }

    /// Goes to a time of the clip. Returns what the given camera of the scene sees.
    pub fn seek(&mut self, seconds: f32, camera: Option<&str>) -> Option<Camera> {
        let clip = self.clip.as_ref()?;
        if clip.apply(&mut self.scene, seconds) {
            self.shadow.drawn = None;
        }
        self.draws = None;
        let bounds = pick::scene_bounds(&self.scene, &self.meshes, None);
        clip.camera(camera?, seconds, bounds)
    }

    /// Lets the effects of a scene at rest go on.
    pub fn set_clock(&mut self, seconds: f32) {
        self.clock = seconds;
    }

    pub fn set_highlight(&mut self, highlight: Highlight) {
        self.highlight = highlight;
        self.overlays = None;
        self.draws = None;
    }

    /// An RGBA8 (sRGB) picture for materials with texture "image:<id>". False when the sizes do not fit.
    pub fn set_image(&mut self, id: &str, width: u32, height: u32, rgba: &[u8]) -> bool {
        self.draws = None;
        self.textures.set_image(id, width, height, rgba)
    }

    /// A finished built-in texture, so that it need not be computed here.
    pub fn set_pattern(&mut self, name: &str, data: &[u8]) -> bool {
        self.draws = None;
        self.textures.set_pattern(name, data)
    }

    pub fn set_options(&mut self, options: Options) {
        self.scene.options = options;
        self.draws = None;
    }

    /// Overrides the quality of every scene.
    pub fn set_quality(&mut self, quality: Quality) {
        self.quality = Some(quality);
    }

    /// Of the last frame.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// World bounds of one object, or of the whole scene. Weather is not part of the scene unless there is nothing else.
    pub fn bounds(&self, id: Option<&str>) -> Option<Bounds> {
        let of = |weather: bool| {
            let all = self.scene.effects.iter().filter(|e| if let Some(id) = id { e.id == id } else { weather || !e.is_weather() });
            all.map(Effect::bounds).fold(pick::scene_bounds(&self.scene, &self.meshes, id), pick::union)
        };
        of(false).or_else(|| of(true))
    }

    /// The particles of this moment, farthest first, and the light they give.
    fn effects(&mut self, camera: &Camera) -> (Vec<effects::Particle>, Vec<effects::Glow>) {
        if self.scene.effects.is_empty() {
            return Default::default();
        }
        self.roofs.check(&self.scene.effects);
        let (scene, meshes, clip) = (&self.scene, &self.meshes, &self.clip);
        // While something plays, only what stands still keeps the rain off.
        let casters = OnceLock::new();
        let casters = || casters.get_or_init(|| pick::roofs(scene, meshes, |i| clip.as_ref().is_some_and(|c| !c.still(i))));
        let roofs = &mut self.roofs;
        let mut fall = |n, from, dir, far| roofs.fall(n, from, dir, far, |o, d, m| pick::fall(casters(), o, d, m));
        let mut around = effects::Around { time: scene.time, clock: self.clock, wind: scene.environment.wind.into(), fall: &mut fall };
        let (mut list, glows) = effects::particles(&scene.effects, &mut around);
        let back = camera.back();
        list.sort_by_cached_key(|p| ordered(Vec3::from(p.pos).dot(back)));
        (list, glows)
    }

    pub fn pick(&self, camera: &Camera, width: u32, height: u32, x: f32, y: f32, px: f32) -> Option<Hit> {
        pick::pick(&self.scene, &self.meshes, camera, width, height, x, y, px)
    }

    fn build_overlays(&self) -> Vec<Overlay> {
        let mut out = vec![];
        let mesh_of = |id: &str| self.scene.objects.iter().find(|o| o.id == id).and_then(|o| self.meshes.get(&o.mesh));
        let mut push = |object: &str, data: &[u8], count: usize, lines, color: Color, alpha, width| {
            if count > 0 {
                let [r, g, b] = color.linear();
                let usage = if lines { wgpu::BufferUsages::VERTEX } else { wgpu::BufferUsages::INDEX };
                out.push(Overlay {
                    object: object.to_owned(),
                    buffer: buffer(&self.device, data, usage),
                    count: count as u32,
                    lines,
                    color: [r, g, b, alpha],
                    width,
                });
            }
        };
        let h = &self.highlight;
        let faces = h.faces.iter().map(|f| (&f.object, &f.faces, ACCENT, 0.42));
        for (object, wanted, color, alpha) in faces.chain(h.hover.iter().map(|f| (&f.object, &f.faces, HOVER, 0.28))) {
            let Some(mesh) = mesh_of(object).filter(|_| !wanted.is_empty()) else { continue };
            let wanted: HashSet<u32> = wanted.iter().copied().collect();
            let indices: Vec<u32> = mesh
                .data
                .indices
                .chunks_exact(3)
                .zip(&mesh.data.faces)
                .filter(|(_, f)| wanted.contains(f))
                .flat_map(|(t, _)| t.iter().copied())
                .collect();
            push(object, bytemuck::cast_slice(&indices), indices.len(), false, color, alpha, 0.0);
        }
        let edges = h.edges.iter().map(|e| (&e.object, &e.edges, ACCENT));
        for (object, wanted, color) in edges.chain(h.hover.iter().map(|e| (&e.object, &e.edges, HOVER))) {
            let Some(mesh) = mesh_of(object).filter(|_| !wanted.is_empty()) else { continue };
            let wanted: HashSet<[u32; 2]> = wanted.iter().flat_map(|&[a, b]| [[a, b], [b, a]]).collect();
            let lines: Vec<Edge> = mesh.data.edges.iter().map(|e| mesh.data.line(*e)).filter(|e| wanted.contains(&[e.a, e.b])).collect();
            push(object, bytemuck::cast_slice(&lines), lines.len(), true, color, 1.0, 3.0);
        }
        for set in &h.verts {
            let dots: Vec<Edge> = set.points.iter().map(|&p| Edge { a: 0, b: 0, pa: p, pb: p }).collect();
            push(&set.object, bytemuck::cast_slice(&dots), dots.len(), true, ACCENT, 1.0, 9.0);
        }
        out
    }

    /// Scene lights, without shadow slots.
    fn lights(&self) -> ([GpuLight; MAX_LIGHTS], usize) {
        let mut out = [GpuLight::default(); MAX_LIGHTS];
        for (l, gpu) in self.scene.lights.iter().zip(&mut out) {
            let m = Mat4::from_cols_array(&l.matrix);
            let forward = -m.z_axis.truncate().normalize_or(Vec3::Z);
            let [r, g, b] = l.color.linear();
            gpu.color_outer = [r * l.intensity, g * l.intensity, b * l.intensity, 0.0];
            gpu.dir_range = (-forward).extend(0.0).into();
            gpu.extra = [0.0, -1.0, l.softness.clamp(0.0, 1.0), 0.0];
            if l.kind == LightKind::Sun {
                continue;
            }
            let spot = l.kind == LightKind::Spot;
            gpu.pos_kind = m.w_axis.truncate().extend(if spot { 2.0 } else { 1.0 }).into();
            gpu.dir_range = forward.extend(l.range).into();
            let half = (l.angle * 0.5).clamp(1.0, 89.0).to_radians();
            gpu.color_outer[3] = half.cos();
            gpu.extra[0] = (half * 0.85).cos();
        }
        (out, self.scene.lights.len().min(MAX_LIGHTS))
    }

    /// Turns the scene into draw lists and uploads their uniforms. Nothing here depends on the camera.
    fn collect(&mut self) -> Draws {
        let mut draws = Draws::default();
        // Slot 0 is never read; it keeps the group bound for the grid.
        let mut uniforms = vec![0u8; STRIDE];
        let mut put = |object: GpuObject| {
            let offset = uniforms.len();
            uniforms.extend_from_slice(bytemuck::bytes_of(&object));
            uniforms.resize(offset + STRIDE, 0);
            offset as u32
        };
        // The first bones are never read; they keep the group bound for everything without bones.
        let mut bones = vec![0u8; BONES];
        let options = &self.scene.options;
        let default = Material::default();
        let mut models = HashMap::new();
        for o in &self.scene.objects {
            let Some(mesh) = self.meshes.get(&o.mesh) else { continue };
            let Some(bounds) = pick::object_bounds(o, mesh) else { continue };
            let model = Mat4::from_cols_array(&o.matrix);
            let det = model.determinant();
            let normal = if det == 0.0 { Mat4::IDENTITY } else { model.inverse().transpose() };
            let scale = [model.x_axis, model.y_axis, model.z_axis].map(|a| a.truncate().length().max(1e-6));
            let base = GpuObject {
                model: model.to_cols_array(),
                normal: normal.to_cols_array(),
                color: [0.0; 4],
                color2: [0.0; 4],
                emissive: [0.0; 4],
                params: [0.0; 4],
                tex: [-1.0, 0.0, 0.0, 0.0],
                scale: [scale[0], scale[1], scale[2], 0.0],
            };
            let skin = mesh.skin_buf.as_ref().filter(|_| mesh.data.damp || pick::bends(o, mesh)).map(|weights| {
                let at = bones.len();
                // Wet cloth has no bones, but weights that need two.
                let own = if mesh.data.damp { &[o.matrix; 2][..] } else { &o.bones };
                for m in own.iter().take(MAX_BONES) {
                    let m = Mat4::from_cols_array(m);
                    bones.extend_from_slice(bytemuck::bytes_of(&[0, 1, 2].map(|i| m.row(i).to_array())));
                }
                bones.resize(at + BONES, 0);
                (weights.clone(), at as u32)
            });
            draws.bends |= skin.is_some();
            draws.bounds = pick::union(draws.bounds, bounds);
            models.insert(o.id.as_str(), (base, mesh, bounds, skin.clone()));
            let item = |offset, range| Item {
                vertices: mesh.vertex_buf.clone(),
                indices: Some((mesh.index_buf.clone(), mesh.index_format)),
                range,
                offset,
                bounds,
                skin: skin.clone(),
            };

            for group in mesh.data.groups.iter().filter(|g| g.index_count > 0) {
                let material = o
                    .materials
                    .get(group.material_slot as usize)
                    .and_then(|m| self.scene.materials.get(m.as_ref()?))
                    .unwrap_or(&default);
                let [r, g, b] = material.color.linear();
                let [er, eg, eb] = material.emissive.linear().map(|c| c * material.emissive_strength);
                let mut flags = if det < 0.0 { MIRRORED } else { 0 } | if mesh.data.damp { DAMP } else { 0 };
                let mut color = [r, g, b, material.opacity.clamp(0.0, 1.0)];
                if o.ghost {
                    let [r, g, b] = ACCENT.linear();
                    color = [r, g, b, 0.28];
                }
                if options.wireframe {
                    color[3] *= 0.12;
                    flags |= WIRE;
                }
                let transmission = if o.ghost || options.wireframe { 0.0 } else { material.transmission.clamp(0.0, 1.0) };
                if color[3] < 1.0 || o.two_sided || transmission > 0.0 {
                    flags |= NO_BACK_TINT;
                }
                let [r2, g2, b2] = material.color2.map_or([r * 0.45, g * 0.45, b * 0.45], Color::linear);
                let tex = material.texture.as_deref().and_then(|name| self.textures.find(name)).map_or(base.tex, |(image, layer)| {
                    [layer as f32, image as u32 as f32, 1.0 / material.texture_scale.abs().max(1e-3), material.bump.clamp(0.0, 3.0)]
                });
                let offset = put(GpuObject {
                    color,
                    color2: [r2, g2, b2, material.clearcoat.clamp(0.0, 1.0)],
                    // About how far light can travel inside, for absorption.
                    emissive: [er, eg, eb, mesh.thick.map_or((bounds.1 - bounds.0).element_sum() / 3.0, |t| t * det.abs().cbrt())],
                    params: [material.metallic, material.roughness, flags as f32, 0.0],
                    tex,
                    scale: [scale[0], scale[1], scale[2], transmission],
                    ..base
                });
                let range = group.first_index..group.first_index + group.index_count;
                if !o.ghost && !options.wireframe && material.opacity >= 0.5 && transmission < 0.5 {
                    draws.casters.push(item(offset, range.clone()));
                    draws.caster_bounds = pick::union(draws.caster_bounds, bounds);
                }
                let list = if o.ghost {
                    &mut draws.ghosts
                } else if transmission > 0.0 {
                    &mut draws.refractive
                } else if color[3] < 1.0 {
                    &mut draws.transparent
                } else {
                    &mut draws.opaque
                };
                list.push(item(offset, range));
            }

            let style = if o.selected {
                // On dense meshes full-strength lines would cover the shading.
                let dense = mesh.data.edges.len() > 1500;
                Some(if dense { (ACCENT, 0.3, 1.2) } else { (ACCENT, 1.0, 2.0) })
            } else if options.wireframe {
                Some((Color([0xc8; 3]), 0.85, 1.2))
            } else if options.edges {
                Some((Color([0x10; 3]), 0.55, 1.2))
            } else {
                None
            };
            if let Some((color, alpha, width)) = style.filter(|_| !mesh.data.edges.is_empty()) {
                let [r, g, b] = color.linear();
                let lines = |data: &MeshData| {
                    let lines: Vec<Edge> = data.edges.iter().map(|e| data.line(*e)).collect();
                    buffer(&self.device, bytemuck::cast_slice(&lines), wgpu::BufferUsages::VERTEX)
                };
                // Outlines of bent things are computed here: they only show while somebody edits.
                let (model, vertices) = match &skin {
                    Some(_) => (Mat4::IDENTITY.to_cols_array(), lines(&pick::bent(o, &mesh.data))),
                    None => (base.model, mesh.edge_buf.get_or_init(|| lines(&mesh.data)).clone()),
                };
                let offset = put(GpuObject { model, color: [r, g, b, alpha], params: [width, 0.0, 0.0, 0.002], ..base });
                draws.edges.push(Item {
                    vertices,
                    indices: None,
                    range: 0..mesh.data.edges.len() as u32,
                    offset,
                    bounds,
                    skin: None,
                });
            }
        }
        for overlay in self.overlays.iter().flatten() {
            let Some((base, mesh, bounds, skin)) = models.get(overlay.object.as_str()) else { continue };
            let (base, bounds) = (*base, *bounds);
            let pull = if overlay.lines { 0.003 } else { 0.001 };
            let offset = put(GpuObject { color: overlay.color, params: [overlay.width, 0.0, 0.0, pull], ..base });
            let range = 0..overlay.count;
            if overlay.lines {
                draws.lines.push(Item { vertices: overlay.buffer.clone(), indices: None, range, offset, bounds, skin: None });
            } else {
                let indices = Some((overlay.buffer.clone(), wgpu::IndexFormat::Uint32));
                draws.faces.push(Item { vertices: mesh.vertex_buf.clone(), indices, range, offset, bounds, skin: skin.clone() });
            }
        }
        let sizes = [uniforms.len() as u64, bones.len() as u64];
        if self.objects.buffers.iter().zip(sizes).any(|(b, s)| s > b.size()) {
            let [a, b] = [0, 1].map(|i| sizes[i].next_power_of_two().max(self.objects.buffers[i].size()));
            self.objects = dynamic_uniforms(&self.device, &self.layouts.object, &[(size_of::<GpuObject>(), a), (BONES, b)]);
        }
        self.queue.write_buffer(&self.objects.buffers[0], 0, &uniforms);
        if draws.bends {
            self.queue.write_buffer(&self.objects.buffers[1], 0, &bones);
        }
        draws
    }

    pub fn render(&mut self, view: &wgpu::TextureView, width: u32, height: u32, camera: &Camera) {
        let size = (width.max(1), height.max(1));
        let quality = self.quality.unwrap_or(self.scene.options.quality);
        let q = level(quality);
        let hdr = q.hdr;
        if self.targets.as_ref().is_none_or(|t| t.size != size || t.samples != q.samples || t.effects != hdr) {
            self.targets = Some(post::Targets::new(&self.device, size, self.format, hdr, q.samples));
            self.scene_bind = None;
        }
        if self.atlas.size != q.shadow_size {
            self.atlas = shadow::Atlas::new(&self.device, q.shadow_size);
            self.shadow.drawn = None;
            self.scene_bind = None;
        }
        self.sets[quality as usize]
            .get_or_insert_with(|| pipelines::Set::new(&self.device, &self.layouts, self.format, hdr, q.samples));
        if hdr {
            self.post.get_or_insert_with(|| post::Post::new(&self.device, self.format));
        }
        if self.overlays.is_none() {
            self.overlays = Some(self.build_overlays());
            self.draws = None;
        }
        if self.draws.is_none() {
            self.draws = Some(self.collect());
        }
        if self.textures.upload(&self.device, &self.queue) {
            self.scene_bind = None;
        }
        let (particles, glows) = self.effects(camera);
        if !particles.is_empty() {
            let bytes: &[u8] = bytemuck::cast_slice(&particles);
            if self.particles.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
                self.particles = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: (bytes.len() as u64).next_power_of_two(),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            self.queue.write_buffer(self.particles.as_ref().expect("made above"), 0, bytes);
            self.sets[quality as usize].as_mut().expect("created above").effects(&self.device, &self.layouts, self.format, hdr, q.samples);
            if let Some(t) = self.targets.as_mut().and_then(|t| t.hdr.as_mut()).filter(|t| t.near.is_none()) {
                t.near = Some(self.layouts.bind_behind(&self.device, &self.white, &t.z));
            }
        }
        let draws = self.draws.as_ref().expect("collected above");
        if draws.bends {
            self.layouts.skin(&self.device);
            let set = self.sets[quality as usize].as_mut().expect("created above");
            set.skin(&self.device, &self.layouts, self.format, hdr, q.samples);
        }

        let env = &self.scene.environment;
        let view_proj = camera.view_proj(size.0, size.1, draws.bounds);
        let (mut lights, mut light_count) = self.lights();
        for (gpu, glow) in lights[light_count..].iter_mut().zip(&glows) {
            let [r, g, b] = glow.color;
            *gpu = GpuLight { pos_kind: glow.pos.extend(1.0).into(), dir_range: [0.0; 4], color_outer: [r, g, b, 0.0], extra: [0.0, -1.0, 0.0, 0.0] };
            light_count += 1;
        }

        // Shadow slots: the first sun, then the first two spots.
        let mut matrices = [Mat4::IDENTITY; shadow::SLOTS];
        let mut offsets = [0.0; 4];
        let mut used = [false; shadow::SLOTS];
        let mut spot = 1;
        let mut sun = None;
        for (i, l) in self.scene.lights.iter().take(MAX_LIGHTS).enumerate() {
            let slot = match l.kind {
                LightKind::Sun => {
                    if sun.is_some() {
                        continue;
                    }
                    sun = Some(i);
                    0
                }
                LightKind::Spot if spot < shadow::SLOTS => {
                    spot += 1;
                    spot - 1
                }
                _ => continue,
            };
            let Some(casters) = draws.caster_bounds else { continue };
            let tile = self.atlas.tile(slot).2;
            let dir = Vec3::from_slice(&lights[i].dir_range[..3]);
            (matrices[slot], offsets[slot]) = if slot == 0 {
                shadow::fit_sun(dir, casters, camera, view_proj, tile)
            } else {
                let at = Vec3::from_slice(&lights[i].pos_kind[..3]);
                shadow::fit_spot(at, dir, l.angle, l.range, casters, tile)
            };
            used[slot] = true;
            lights[i].extra[1] = slot as f32;
        }

        let dist = camera.distance();
        let extent = camera.ortho.map_or(dist, f32::abs);
        let back = camera.back();
        let view_up = {
            let up = Vec3::from(camera.up).try_normalize().unwrap_or(Vec3::Z);
            if up.cross(back).length_squared() < 1e-6 { if back.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z } } else { up }
        };
        let right = view_up.cross(back).normalize();
        let up = back.cross(right);
        let aspect = size.0 as f32 / size.1 as f32;
        let fov = if camera.ortho.is_some() { 40.0 } else { camera.fov.clamp(1.0, 170.0) };
        let tan = (fov.to_radians() * 0.5).tan();
        let encode = !self.format.has_srgb_suffix();
        let exposure = env.exposure.max(0.0);
        let background = env.background.map_or([0.0; 4], |c| {
            let [r, g, b] = if hdr { untonemap(c.linear(), exposure) } else { c.linear() };
            [r, g, b, 1.0]
        });
        let vec4 = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
        let (sun_dir, sun_color) = sun.map_or(([0.0; 4], [0.0; 4]), |i| {
            let l = &lights[i];
            let c = l.color_outer;
            (vec4([l.dir_range[0], l.dir_range[1], l.dir_range[2]], 1.0), [c[0] / 3.0, c[1] / 3.0, c[2] / 3.0, 0.0])
        });
        let globals = Globals {
            view_proj: view_proj.to_cols_array(),
            shadow: matrices.map(|m| m.to_cols_array()),
            shadow_rect: std::array::from_fn(|i| self.atlas.rect(i)),
            shadow_offset: offsets,
            eye: vec4(camera.eye, camera.ortho.is_some() as u32 as f32),
            back: back.extend(dist).into(),
            right: (right * tan * aspect).extend(0.0).into(),
            up: (up * tan).extend(0.0).into(),
            sky: vec4(env.sky.linear(), 0.0),
            horizon: vec4(env.horizon.linear(), 0.0),
            ground: vec4(env.ground.linear(), env.intensity),
            background,
            sun_dir,
            sun_color,
            misc: [light_count as f32, encode as u32 as f32, exposure, env.fog.max(0.0)],
            viewport: [size.0 as f32, size.1 as f32, !hdr as u32 as f32, (extent * 12.0).max(25.0)],
            grid: [camera.target[0], camera.target[1], q.shadow_taps as f32, quality as u32 as f32],
            lights,
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));

        let dof = hdr && camera.aperture > 0.0 && camera.ortho.is_none();
        let ao = hdr && env.ao > 0.0;
        let bloom = hdr && env.bloom > 0.0;
        if hdr {
            let h = size.1 as f32;
            let params = post::Params {
                view: [
                    if let Some(o) = camera.ortho { o.abs() * 0.5 * aspect } else { tan * aspect },
                    camera.ortho.map_or(tan, |o| o.abs() * 0.5),
                    camera.ortho.is_some() as u32 as f32,
                    (extent * 0.06).clamp(0.02, 0.8),
                ],
                fx: [
                    env.bloom.clamp(0.0, 1.0) * 0.5,
                    exposure,
                    camera.focus.unwrap_or(dist).max(1e-3),
                    (camera.aperture * 0.012 * h).min(h * 0.03),
                ],
                more: [encode as u32 as f32, q.ao_samples as f32, dof as u32 as f32, env.ao.clamp(0.0, 1.0)],
            };
            let post = self.post.as_ref().expect("created above");
            self.queue.write_buffer(&post.params, 0, bytemuck::bytes_of(&params));
        }

        // Cull, then sort: opaque and liquids front to back, transparent back to front.
        let frustum = planes(view_proj);
        let opaque = seen(draws.opaque.iter(), 1.0, &frustum, back);
        // Without the float target there is nothing to read, so liquids are drawn like glass.
        let (mixed, liquid): (&[Item], &[Item]) = if hdr { (&[], &draws.refractive) } else { (&draws.refractive, &[]) };
        let transparent = seen(draws.transparent.iter().chain(mixed), -1.0, &frustum, back);
        let liquid = seen(liquid.iter(), 1.0, &frustum, back);
        let shown = opaque.iter().chain(&liquid).chain(&transparent);
        self.stats = Stats {
            draws: shown.clone().count() as u32,
            triangles: shown.map(|i| i.range.len() as u32 / 3).sum(),
        };
        let refract = !liquid.is_empty();
        if refract {
            let set = self.sets[quality as usize].as_mut().expect("created above");
            set.water(&self.device, &self.layouts, draws.bends, q.samples);
            let t = self.targets.as_mut().and_then(|t| t.hdr.as_mut()).expect("liquids only with effects");
            if t.behind.is_none() {
                let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
                let colour = texture(&self.device, size, post::HDR, 1, usage);
                let bind = self.layouts.bind_behind(&self.device, &colour, &t.z);
                t.behind = Some((colour, bind));
            }
        }

        let targets = self.targets.as_ref().expect("created above");
        let set = self.sets[quality as usize].as_ref().expect("created above");
        let objects = &self.objects.bind;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let depth_attachment = |view, store| wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store }),
            stencil_ops: None,
        };

        if self.shadow.drawn != Some(matrices) {
            let mut data = vec![0u8; shadow::SLOTS * STRIDE];
            for (i, m) in matrices.iter().enumerate() {
                data[i * STRIDE..][..64].copy_from_slice(bytemuck::bytes_of(&m.to_cols_array()));
            }
            self.queue.write_buffer(&self.shadow.light.buffers[0], 0, &data);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                depth_stencil_attachment: Some(depth_attachment(&self.atlas.view, wgpu::StoreOp::Store)),
                ..Default::default()
            });
            for slot in (0..shadow::SLOTS).filter(|&s| used[s]) {
                let (x, y, s) = self.atlas.tile(slot);
                pass.set_viewport(x as f32, y as f32, s as f32, s as f32, 0.0, 1.0);
                pass.set_scissor_rect(x, y, s, s);
                pass.set_bind_group(0, &self.shadow.light.bind, &[(slot * STRIDE) as u32]);
                let lit = planes(matrices[slot]);
                let p = &self.layouts.shadow;
                run(&mut pass, &p.plain, p.skin.as_ref(), objects, draws.casters.iter().filter(|i| visible(&lit, i.bounds)));
            }
            drop(pass);
            self.shadow.drawn = Some(matrices);
        }

        if let (true, Some(t)) = (ao || refract || !particles.is_empty(), &targets.hdr) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.z,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 1e5, g: 0.0, b: 0.0, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(depth_attachment(&t.z_depth, wgpu::StoreOp::Discard)),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.globals_bind, &[]);
            let p = &self.layouts.prepass;
            run(&mut pass, &p.plain, p.skin.as_ref(), objects, opaque.iter().copied());
            drop(pass);
            if ao {
                self.post.as_ref().expect("created above").occlusion(&self.device, &mut encoder, t);
            }
        }

        if self.scene_bind.is_none() || ao != self.samplers.bound_ao {
            self.samplers.bound_ao = ao;
            let ao_view = targets.hdr.as_ref().filter(|_| ao).map_or(&self.white, |t| &t.ao);
            self.scene_bind = Some(self.samplers.bind(&self.device, &self.layouts, &self.atlas.view, ao_view, self.textures.views()));
        }
        let scene_bind = self.scene_bind.as_ref().expect("created above");

        let overlays = |pass: &mut wgpu::RenderPass| {
            pass.set_bind_group(0, &self.globals_bind, &[]);
            if self.scene.options.grid {
                pass.set_pipeline(&set.grid);
                pass.set_bind_group(1, objects, &[0, 0]);
                pass.draw(0..6, 0..1);
            }
            run(pass, &set.ghost.plain, set.ghost.skin.as_ref(), objects, draws.ghosts.iter());
            run(pass, &set.line, None, objects, draws.edges.iter().filter(|i| visible(&frustum, i.bounds)));
            run(pass, &set.flat.plain, set.flat.skin.as_ref(), objects, draws.faces.iter());
            run(pass, &set.line, None, objects, draws.lines.iter());
        };
        {
            let (color, resolve) = match &targets.hdr {
                Some(t) => match &t.msaa {
                    Some(m) => (&m.0, Some(&t.resolved)),
                    None => (&t.resolved, None),
                },
                None => (view, None),
            };
            let keep = resolve.is_none() || refract;
            let colour = |load| {
                [Some(wgpu::RenderPassColorAttachment {
                    view: color,
                    depth_slice: None,
                    resolve_target: resolve,
                    ops: wgpu::Operations { load, store: if keep { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard } },
                })]
            };
            let glass = |pass: &mut wgpu::RenderPass| {
                for &item in &transparent {
                    run(pass, &set.back.plain, set.back.skin.as_ref(), objects, std::iter::once(item));
                    run(pass, &set.front.plain, set.front.skin.as_ref(), objects, std::iter::once(item));
                }
                if let (false, Some(pipeline), Some(buffer)) = (particles.is_empty(), &set.effects, &self.particles) {
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(1, objects, &[0, 0]);
                    if let Some(near) = targets.hdr.as_ref().and_then(|t| t.near.as_ref()) {
                        pass.set_bind_group(3, near, &[]);
                    }
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..6, 0..particles.len() as u32);
                }
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &colour(wgpu::LoadOp::Clear(wgpu::Color::BLACK)),
                depth_stencil_attachment: Some(depth_attachment(
                    &targets.depth,
                    if hdr { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                )),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(2, scene_bind, &[]);
            run(&mut pass, &set.opaque.plain, set.opaque.skin.as_ref(), objects, opaque.iter().copied());
            // After the opaque surfaces, so that only uncovered pixels pay for it.
            pass.set_pipeline(&set.sky);
            pass.set_bind_group(1, objects, &[0, 0]);
            pass.draw(0..3, 0..1);
            if let (true, Some(t), Some(water)) = (refract, &targets.hdr, &set.water) {
                // Liquids look at what is there so far, then glass goes over them.
                drop(pass);
                let (behind, bind) = t.behind.as_ref().expect("made above");
                let from = t.resolved.texture();
                encoder.copy_texture_to_texture(from.as_image_copy(), behind.texture().as_image_copy(), from.size());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &colour(wgpu::LoadOp::Load),
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.depth,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(2, scene_bind, &[]);
                pass.set_bind_group(3, bind, &[]);
                run(&mut pass, &water.plain, water.skin.as_ref(), objects, liquid.iter().copied());
                glass(&mut pass);
            } else {
                glass(&mut pass);
                if !hdr {
                    overlays(&mut pass);
                }
            }
        }
        if let Some(t) = &targets.hdr {
            let post = self.post.as_ref().expect("created above");
            let composite = post.effects(&self.device, &mut encoder, t, bloom, dof);
            // Lines need smooth edges and depth; a picture without them does not.
            let bare = !self.scene.options.grid && [&draws.ghosts, &draws.edges, &draws.faces, &draws.lines].iter().all(|l| l.is_empty());
            let smooth = t.msaa.as_ref().filter(|_| !bare);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: smooth.map_or(view, |m| &m.1),
                    depth_slice: None,
                    resolve_target: smooth.map(|_| view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: if smooth.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                    },
                })],
                depth_stencil_attachment: (!bare).then(|| wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(if bare { &post.last } else { &post.composite[(q.samples > 1) as usize] });
            pass.set_bind_group(0, &composite, &[]);
            pass.draw(0..3, 0..1);
            if !bare {
                overlays(&mut pass);
            }
        }
        self.queue.submit([encoder.finish()]);
    }
}
