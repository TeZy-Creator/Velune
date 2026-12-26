//! The "FRM3" mesh byte format: indexed, 16 bytes per vertex.

use anyhow::{Result, ensure};
use glam::{Vec2, Vec2Swizzles, Vec3, Vec3Swizzles};

const MAGIC: u32 = 0x334D_5246;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    /// Octahedral, snorm.
    pub normal: [i16; 2],
}

impl Vertex {
    pub fn new(pos: Vec3, normal: Vec3) -> Self {
        let n = normal / (normal.x.abs() + normal.y.abs() + normal.z.abs()).max(1e-12);
        let mut e = n.xy();
        if n.z < 0.0 {
            e = (Vec2::ONE - e.yx().abs()) * Vec2::new(1f32.copysign(e.x), 1f32.copysign(e.y));
        }
        Vertex { pos: pos.into(), normal: e.to_array().map(|c| (c.clamp(-1.0, 1.0) * 32767.0).round() as i16) }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Group {
    pub first_index: u32,
    pub index_count: u32,
    pub material_slot: u32,
}

/// A line for the GPU. `a` and `b` are vertices of the original mesh.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Edge {
    pub a: u32,
    pub b: u32,
    pub pa: [f32; 3],
    pub pb: [f32; 3],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    /// Three per triangle.
    pub indices: Vec<u32>,
    /// Face id of each triangle.
    pub faces: Vec<u32>,
    pub groups: Vec<Group>,
    /// Vertex of the original mesh behind each vertex here, which are split along hard edges.
    pub source: Vec<u32>,
    /// Ends of each edge, as vertices of this list.
    pub edges: Vec<[u32; 2]>,
    /// Bones and their shares (of 255) for each vertex; empty without a rig.
    pub skin: Vec<[[u8; 4]; 2]>,
}

impl MeshData {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() >= 20, "mesh: truncated header");
        let head: [u32; 5] = bytemuck::pod_read_unaligned(&bytes[..20]);
        ensure!(head[0] == MAGIC, "mesh: bad magic");
        let [_, nv, ni, ng, ne] = head.map(u64::from);
        ensure!(ni.is_multiple_of(3), "mesh: index count is not a multiple of 3");
        let lengths = [nv * 16, ni * 4, ni / 3 * 4, ng * 12, nv * 4, ne * 8];
        let plain = 20 + lengths.iter().sum::<u64>();
        ensure!([plain, plain + nv * 8].contains(&(bytes.len() as u64)), "mesh: length does not match header");
        let (body, skin) = bytes.split_at(plain as usize);
        let mut rest = &body[20..];
        let [v, i, f, g, s, e] = lengths.map(|n| {
            let (part, tail) = rest.split_at(n as usize);
            rest = tail;
            part
        });
        let mesh = Self {
            vertices: bytemuck::pod_collect_to_vec(v),
            indices: bytemuck::pod_collect_to_vec(i),
            faces: bytemuck::pod_collect_to_vec(f),
            groups: bytemuck::pod_collect_to_vec(g),
            source: bytemuck::pod_collect_to_vec(s),
            edges: bytemuck::pod_collect_to_vec(e),
            skin: bytemuck::pod_collect_to_vec(skin),
        };
        ensure!(mesh.indices.iter().chain(mesh.edges.as_flattened()).all(|&i| (i as u64) < nv), "mesh: index out of range");
        ensure!(
            mesh.groups.iter().all(|g| g.first_index as u64 + g.index_count as u64 <= ni),
            "mesh: group out of range"
        );
        ensure!(mesh.skin.iter().all(|s| s[0].iter().all(|&b| (b as usize) < crate::MAX_BONES)), "mesh: too many bones");
        let finite = |p: &[f32; 3]| p.iter().all(|c| c.is_finite());
        ensure!(
            mesh.vertices.iter().all(|v| finite(&v.pos)),
            "mesh: non-finite coordinate"
        );
        Ok(mesh)
    }

    pub fn line(&self, [a, b]: [u32; 2]) -> Edge {
        let (i, j) = (a as usize, b as usize);
        Edge { a: self.source[i], b: self.source[j], pa: self.vertices[i].pos, pb: self.vertices[j].pos }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let lengths = [self.vertices.len(), self.indices.len(), self.groups.len(), self.edges.len()].map(|n| n as u32);
        let head = [[MAGIC].as_slice(), &lengths].concat();
        [
            bytemuck::cast_slice(&head),
            bytemuck::cast_slice(&self.vertices),
            bytemuck::cast_slice(&self.indices),
            bytemuck::cast_slice(&self.faces),
            bytemuck::cast_slice(&self.groups),
            bytemuck::cast_slice::<_, u8>(&self.source),
            bytemuck::cast_slice(&self.edges),
            bytemuck::cast_slice(&self.skin),
        ]
        .concat()
    }
}
