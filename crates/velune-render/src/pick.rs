use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use glam::{Mat4, Vec2, Vec3, Vec4};
use serde::Serialize;

use crate::mesh::{Edge, MeshData};
use crate::scene::{Bounds, Camera, Object, Scene};
use std::borrow::Cow;

/// A mesh held by the renderer, with what picking needs.
pub struct Mesh {
    pub(crate) data: MeshData,
    pub(crate) bounds: Option<Bounds>,
    /// Liquids: how far light travels inside, about.
    pub(crate) thick: Option<f32>,
    pub(crate) vertex_buf: wgpu::Buffer,
    pub(crate) index_buf: wgpu::Buffer,
    pub(crate) index_format: wgpu::IndexFormat,
    /// Made the first time lines are drawn.
    pub(crate) edge_buf: OnceLock<wgpu::Buffer>,
    pub(crate) skin_buf: Option<wgpu::Buffer>,
    /// Box of the vertices that each bone pulls on.
    pub(crate) bone_bounds: Vec<Option<Bounds>>,
    pub(crate) bvh: OnceLock<Bvh>,
    /// One vertex here for each original one.
    pub(crate) places: OnceLock<HashMap<u32, u32>>,
    /// Edge numbers by the original vertex they start from.
    pub(crate) edge_map: OnceLock<HashMap<u32, Vec<u32>>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub object: String,
    pub face: u32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub edge: Option<[u32; 2]>,
    pub vertex: Option<u32>,
    pub distance: f32,
}

struct Node {
    min: Vec3,
    max: Vec3,
    /// Leaf: first triangle and count. Inner node: first of two children and 0.
    start: u32,
    count: u32,
}

pub(crate) struct Bvh {
    nodes: Vec<Node>,
    tris: Vec<u32>,
}

fn tri(data: &MeshData, t: u32) -> [Vec3; 3] {
    let i = &data.indices[t as usize * 3..][..3];
    [0, 1, 2].map(|k| data.vertices[i[k] as usize].pos.into())
}

const LEAF: usize = 8;

impl Bvh {
    /// Median split on the longest axis of the triangle centres.
    fn build(data: &MeshData) -> Self {
        // Triangle boxes, reordered in place so that every node is a contiguous run.
        let mut items: Vec<(Vec3, Vec3, u32)> = (0..(data.indices.len() / 3) as u32)
            .map(|t| {
                let [a, b, c] = tri(data, t);
                (a.min(b).min(c), a.max(b).max(c), t)
            })
            .collect();
        let empty = || Node { min: Vec3::MAX, max: Vec3::MIN, start: 0, count: 0 };
        let mut nodes = vec![empty()];
        let mut todo = vec![(0, 0, items.len())];
        while let Some((node, start, end)) = todo.pop() {
            let run = &mut items[start..end];
            let (mut min, mut max, mut lo, mut hi) = (Vec3::MAX, Vec3::MIN, Vec3::MAX, Vec3::MIN);
            for &(a, b, _) in run.iter() {
                (min, max) = (min.min(a), max.max(b));
                (lo, hi) = (lo.min(a + b), hi.max(a + b));
            }
            (nodes[node].min, nodes[node].max) = (min, max);
            if run.len() <= LEAF {
                (nodes[node].start, nodes[node].count) = (start as u32, (end - start) as u32);
                continue;
            }
            let axis = (hi - lo).max_position();
            let mid = run.len() / 2;
            run.select_nth_unstable_by(mid, |a, b| (a.0[axis] + a.1[axis]).total_cmp(&(b.0[axis] + b.1[axis])));
            let child = nodes.len();
            nodes[node].start = child as u32;
            nodes.extend([empty(), empty()]);
            todo.extend([(child, start, start + mid), (child + 1, start + mid, end)]);
        }
        Bvh { nodes, tris: items.into_iter().map(|i| i.2).collect() }
    }

    /// Nearest triangle closer than `best`; both faces count.
    fn cast(&self, data: &MeshData, origin: Vec3, dir: Vec3, mut best: f32) -> Option<(u32, f32)> {
        let inv = dir.recip();
        let mut found = None;
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let node = &self.nodes[i as usize];
            let (a, b) = ((node.min - origin) * inv, (node.max - origin) * inv);
            let near = a.min(b).max_element().max(0.0);
            let far = a.max(b).min_element();
            if near > far * 1.000_01 || near > best {
                continue;
            }
            if node.count == 0 {
                if !self.tris.is_empty() {
                    stack.extend([node.start, node.start + 1]);
                }
                continue;
            }
            for &t in &self.tris[node.start as usize..][..node.count as usize] {
                let [p0, p1, p2] = tri(data, t);
                let (e1, e2) = (p1 - p0, p2 - p0);
                let p = dir.cross(e2);
                let det = e1.dot(p);
                if det == 0.0 {
                    continue;
                }
                let s = origin - p0;
                let u = s.dot(p) / det;
                let q = s.cross(e1);
                let v = dir.dot(q) / det;
                let d = e2.dot(q) / det;
                if u >= -1e-6 && v >= -1e-6 && u + v <= 1.000_002 && d > 0.0 && d < best {
                    (best, found) = (d, Some((t, d)));
                }
            }
        }
        found
    }
}

pub(crate) fn transform_bounds(m: Mat4, (a, b): Bounds) -> Bounds {
    (0..8).fold((Vec3::MAX, Vec3::MIN), |(lo, hi), i| {
        let pick = |bit: u32, k: usize| if i & bit == 0 { a[k] } else { b[k] };
        let p = m.transform_point3(Vec3::new(pick(1, 0), pick(2, 1), pick(4, 2)));
        (lo.min(p), hi.max(p))
    })
}

pub(crate) fn union(a: Option<Bounds>, b: Bounds) -> Option<Bounds> {
    Some(a.map_or(b, |a| (a.0.min(b.0), a.1.max(b.1))))
}

pub(crate) fn scene_bounds(scene: &Scene, meshes: &HashMap<String, Mesh>, id: Option<&str>) -> Option<Bounds> {
    scene.objects.iter().filter(|o| id.is_none_or(|id| o.id == id)).fold(None, |acc, o| {
        match meshes.get(&o.mesh).and_then(|m| object_bounds(o, m)) {
            Some(b) => union(acc, b),
            None => acc,
        }
    })
}

/// World box. Bent vertices lie between the places their bones would put them, so the boxes of the bones contain them.
pub(crate) fn object_bounds(o: &Object, mesh: &Mesh) -> Option<Bounds> {
    if !bends(o, mesh) {
        return Some(transform_bounds(Mat4::from_cols_array(&o.matrix), mesh.bounds?));
    }
    let boxes = o.bones.iter().zip(&mesh.bone_bounds).filter_map(|(m, b)| Some(transform_bounds(Mat4::from_cols_array(m), (*b)?)));
    boxes.fold(None, union)
}

pub(crate) fn bends(o: &Object, mesh: &Mesh) -> bool {
    !o.bones.is_empty() && mesh.skin_buf.is_some()
}

/// What can be fallen on: box, matrix from the world, geometry. Bent things and `skip`ped ones are left out.
pub(crate) type Roof<'a> = (Bounds, Mat4, &'a Mesh);

pub(crate) fn roofs<'a>(scene: &Scene, meshes: &'a HashMap<String, Mesh>, skip: impl Fn(usize) -> bool) -> Vec<Roof<'a>> {
    let rigid = scene.objects.iter().enumerate().filter(|(i, o)| !o.ghost && !skip(*i));
    rigid.filter_map(|(_, o)| {
        let mesh = meshes.get(&o.mesh).filter(|m| !m.data.indices.is_empty() && !bends(o, m))?;
        let model = Mat4::from_cols_array(&o.matrix);
        (model.determinant() != 0.0).then_some((object_bounds(o, mesh)?, model.inverse(), mesh))
    }).collect()
}

/// Distance to the first thing on the way.
pub(crate) fn fall(roofs: &[Roof], origin: Vec3, dir: Vec3, far: f32) -> Option<f32> {
    let mut best = far;
    let mut found = None;
    for ((lo, hi), inv, mesh) in roofs {
        let (a, b) = ((*lo - origin) * dir.recip(), (*hi - origin) * dir.recip());
        let near = a.min(b).max_element().max(0.0);
        if near > a.max(b).min_element() * 1.000_01 || near > best {
            continue;
        }
        let bvh = mesh.bvh.get_or_init(|| Bvh::build(&mesh.data));
        if let Some((_, d)) = bvh.cast(&mesh.data, inv.transform_point3(origin), inv.transform_vector3(dir), best) {
            (best, found) = (d, Some(d));
        }
    }
    found
}

/// The mesh in world space as its bones hold it, for picking and outlines. The GPU does this itself.
pub(crate) fn bent(o: &Object, data: &MeshData) -> MeshData {
    let bones: Vec<Mat4> = o.bones.iter().map(Mat4::from_cols_array).collect();
    let mut out = data.clone();
    for (v, [bone, share]) in out.vertices.iter_mut().zip(&data.skin) {
        let p = Vec3::from(v.pos);
        let part = |k: usize| bones.get(bone[k] as usize).map_or(p, |m| m.transform_point3(p)) * (share[k] as f32 / 255.0);
        v.pos = (0..4).map(part).sum::<Vec3>().into();
    }
    out
}

/// Pixel position of a clip-space point.
pub(crate) fn to_screen(clip: Vec4, width: u32, height: u32) -> Vec2 {
    Vec2::new((clip.x / clip.w + 1.0) * 0.5 * width as f32, (1.0 - clip.y / clip.w) * 0.5 * height as f32)
}

/// Frontmost hit under pixel (x, y); `px` is the snapping radius for edges and vertices.
#[allow(clippy::too_many_arguments)]
pub fn pick(
    scene: &Scene,
    meshes: &HashMap<String, Mesh>,
    camera: &Camera,
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    px: f32,
) -> Option<Hit> {
    let bounds = scene_bounds(scene, meshes, None);
    let (origin, dir) = camera.ray(width, height, x, y, bounds);
    let mut best = f32::MAX;
    let mut found = None;
    for o in scene.objects.iter().filter(|o| !o.ghost) {
        let Some(mesh) = meshes.get(&o.mesh).filter(|m| !m.data.indices.is_empty()) else { continue };
        let bend = bends(o, mesh);
        let model = if bend { Mat4::IDENTITY } else { Mat4::from_cols_array(&o.matrix) };
        if model.determinant() == 0.0 {
            continue;
        }
        let inv = model.inverse();
        // Skip the whole object (and building its tree) when the ray misses its box.
        let Some((lo, hi)) = object_bounds(o, mesh) else { continue };
        let (a, b) = ((lo - origin) * dir.recip(), (hi - origin) * dir.recip());
        if a.min(b).max_element().max(0.0) > a.max(b).min_element() * 1.000_01 {
            continue;
        }
        // The direction stays unnormalised so that distances remain world distances.
        if bend {
            let data = bent(o, &mesh.data);
            if let Some((t, d)) = Bvh::build(&data).cast(&data, origin, dir, best) {
                (best, found) = (d, Some((o, None, Cow::Owned(data), model, t)));
            }
            continue;
        }
        let bvh = mesh.bvh.get_or_init(|| Bvh::build(&mesh.data));
        if let Some((t, d)) = bvh.cast(&mesh.data, inv.transform_point3(origin), inv.transform_vector3(dir), best) {
            (best, found) = (d, Some((o, Some(mesh), Cow::Borrowed(&mesh.data), model, t)));
        }
    }
    let (object, mesh, data, model, t) = found?;
    let data: &MeshData = &data;
    let face = data.faces.get(t as usize).copied().unwrap_or(t);
    let [p0, p1, p2] = tri(data, t);
    let normal = model.inverse().transpose().transform_vector3((p1 - p0).cross(p2 - p0)).normalize_or_zero();
    let point = origin + dir * best;

    // Edges carry no face id, so match them by the face's corners.
    let corners: HashSet<u32> = (0..data.faces.len())
        .filter(|&i| data.faces[i] == face)
        .flat_map(|i| [0, 1, 2].map(|k| data.source[data.indices[3 * i + k] as usize]))
        .collect();
    let index = || {
        let mut map: HashMap<u32, Vec<u32>> = HashMap::with_capacity(data.edges.len());
        for (i, e) in data.edges.iter().enumerate() {
            map.entry(data.source[e[0] as usize]).or_default().push(i as u32);
        }
        map
    };
    let own;
    let edge_map = match mesh {
        Some(m) => m.edge_map.get_or_init(index),
        None => {
            own = index();
            &own
        }
    };
    let mvp = camera.view_proj(width, height, bounds) * model;
    let cursor = Vec2::new(x, y);
    let mut edge: Option<(f32, [u32; 2])> = None;
    let mut vertex: Option<(f32, u32)> = None;
    for &i in corners.iter().filter_map(|c| edge_map.get(c)).flatten() {
        let Edge { a, b, pa, pb } = data.line(data.edges[i as usize]);
        if !corners.contains(&b) {
            continue;
        }
        let (mut ca, mut cb) = (mvp * Vec3::from(pa).extend(1.0), mvp * Vec3::from(pb).extend(1.0));
        for (c, id) in [(ca, a), (cb, b)] {
            if c.z >= 0.0 {
                let d = to_screen(c, width, height).distance(cursor);
                if d <= px && vertex.is_none_or(|v| d < v.0) {
                    vertex = Some((d, id));
                }
            }
        }
        if ca.z < 0.0 && cb.z < 0.0 {
            continue;
        }
        if ca.z < 0.0 {
            ca = ca.lerp(cb, ca.z / (ca.z - cb.z));
        } else if cb.z < 0.0 {
            cb = cb.lerp(ca, cb.z / (cb.z - ca.z));
        }
        let (sa, sb) = (to_screen(ca, width, height), to_screen(cb, width, height));
        let s = ((cursor - sa).dot(sb - sa) / (sb - sa).length_squared().max(1e-9)).clamp(0.0, 1.0);
        let d = sa.lerp(sb, s).distance(cursor);
        if d <= px && edge.is_none_or(|e| d < e.0) {
            edge = Some((d, [a, b]));
        }
    }
    Some(Hit {
        object: object.id.clone(),
        face,
        point: point.into(),
        normal: normal.into(),
        edge: edge.map(|e| e.1),
        vertex: vertex.map(|v| v.1),
        distance: point.distance(camera.eye.into()),
    })
}
