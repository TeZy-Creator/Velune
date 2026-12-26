//! Polygon mesh: n-gon faces over shared vertices. Adjacency is derived on demand.
use anyhow::{Result, bail};
use glam::{DAffine3, DVec2, DVec3};
use rustc_hash::FxHashMap as HashMap;
use std::collections::BTreeSet;
use std::sync::Arc;

/// What a face carries through every operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attr {
    /// Semantic names such as `extrude1.cap`; they survive topology changes, indices do not.
    pub tags: BTreeSet<String>,
    pub material: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Face {
    /// Counter-clockwise seen from outside, at least 3 distinct vertices, no holes.
    pub v: Vec<u32>,
    pub attr: Arc<Attr>,
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub pos: Vec<DVec3>,
    pub faces: Vec<Face>,
}

pub type Edge = (u32, u32);

/// Undirected edge key.
pub fn edge(a: u32, b: u32) -> Edge {
    if a < b { (a, b) } else { (b, a) }
}

/// Memoised "same attributes plus this tag", so faces keep sharing one allocation.
#[derive(Default)]
#[allow(clippy::type_complexity)]
pub struct Tagger(HashMap<(*const Attr, String), (Arc<Attr>, Arc<Attr>)>);

impl Tagger {
    pub fn add(&mut self, attr: &Arc<Attr>, tag: &str) -> Arc<Attr> {
        // The source Arc is stored too: it keeps the pointer key valid.
        self.0
            .entry((Arc::as_ptr(attr), tag.to_string()))
            .or_insert_with(|| {
                let mut a = (**attr).clone();
                a.tags.insert(tag.to_string());
                (attr.clone(), Arc::new(a))
            })
            .1
            .clone()
    }
}

impl Mesh {
    pub fn vert(&mut self, p: DVec3) -> u32 {
        self.pos.push(p);
        (self.pos.len() - 1) as u32
    }

    pub fn face(&mut self, v: impl Into<Vec<u32>>, attr: &Arc<Attr>) {
        self.faces.push(Face { v: v.into(), attr: attr.clone() });
    }

    pub fn tag_attr(tag: String) -> Arc<Attr> {
        Arc::new(Attr { tags: [tag].into(), material: None })
    }

    /// Newell normal scaled by twice the area; robust for concave and slightly bent n-gons.
    pub fn area_vec(&self, f: &Face) -> DVec3 {
        let o = self.pos[f.v[0] as usize];
        let mut n = DVec3::ZERO;
        for i in 1..f.v.len() - 1 {
            n += (self.pos[f.v[i] as usize] - o).cross(self.pos[f.v[i + 1] as usize] - o);
        }
        n
    }

    pub fn normal(&self, f: &Face) -> DVec3 {
        self.area_vec(f).normalize_or_zero()
    }

    pub fn center(&self, f: &Face) -> DVec3 {
        f.v.iter().map(|&i| self.pos[i as usize]).sum::<DVec3>() / f.v.len() as f64
    }

    /// Undirected edge -> indices of the faces using it. Two faces means manifold.
    pub fn edges(&self) -> HashMap<Edge, Vec<u32>> {
        let mut m: HashMap<Edge, Vec<u32>> = HashMap::with_capacity_and_hasher(self.faces.len() * 2, Default::default());
        for (i, f) in self.faces.iter().enumerate() {
            for (a, b) in ring(&f.v) {
                m.entry(edge(a, b)).or_default().push(i as u32);
            }
        }
        m
    }

    /// Area-weighted vertex normals.
    pub fn vertex_normals(&self) -> Vec<DVec3> {
        let mut n = vec![DVec3::ZERO; self.pos.len()];
        for f in &self.faces {
            let a = self.area_vec(f);
            for &v in &f.v {
                n[v as usize] += a;
            }
        }
        n.iter().map(|n| n.normalize_or_zero()).collect()
    }

    pub fn bounds(&self) -> Option<(DVec3, DVec3)> {
        let first = *self.pos.first()?;
        Some(self.pos.iter().fold((first, first), |(a, b), &p| (a.min(p), b.max(p))))
    }

    /// Signed volume; only meaningful for closed meshes.
    pub fn volume(&self) -> f64 {
        let o = self.bounds().map_or(DVec3::ZERO, |(a, b)| (a + b) / 2.0);
        self.triangles()
            .iter()
            .map(|(t, _)| {
                let [a, b, c] = t.map(|i| self.pos[i as usize] - o);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    pub fn area(&self) -> f64 {
        self.faces.iter().map(|f| self.area_vec(f).length() / 2.0).sum()
    }

    /// Triangles with the index of the face they came from.
    pub fn triangles(&self) -> Vec<([u32; 3], u32)> {
        let mut out = Vec::with_capacity(self.faces.len() * 2);
        for (i, f) in self.faces.iter().enumerate() {
            for t in self.triangulate(f) {
                out.push((t, i as u32));
            }
        }
        out
    }

    pub fn triangulate(&self, f: &Face) -> Vec<[u32; 3]> {
        let v = &f.v;
        if v.len() == 3 {
            return vec![[v[0], v[1], v[2]]];
        }
        let n = self.normal(f);
        let convex = (0..v.len()).all(|i| {
            let [a, b, c] = [i, (i + 1) % v.len(), (i + 2) % v.len()].map(|k| self.pos[v[k] as usize]);
            (b - a).cross(c - b).dot(n) >= 0.0
        });
        if v.len() == 4 && convex {
            // Shorter diagonal gives better-shaped triangles.
            let p = |k: usize| self.pos[v[k] as usize];
            return if p(0).distance_squared(p(2)) <= p(1).distance_squared(p(3)) {
                vec![[v[0], v[1], v[2]], [v[0], v[2], v[3]]]
            } else {
                vec![[v[1], v[2], v[3]], [v[1], v[3], v[0]]]
            };
        }
        let (x, y) = plane_axes(n);
        let pts: Vec<DVec2> = v.iter().map(|&i| self.pos[i as usize]).map(|p| DVec2::new(p.dot(x), p.dot(y))).collect();
        let t = triangulate_2d(&pts, &[]);
        // earcut drops collinear points, which would open T-junctions; a fan keeps every edge.
        if t.len() == v.len() - 2 {
            t.into_iter().map(|t| t.map(|i| v[i as usize])).collect()
        } else {
            (1..v.len() - 1).map(|i| [v[0], v[i], v[i + 1]]).collect()
        }
    }

    pub fn transform(&mut self, m: &DAffine3) {
        for p in &mut self.pos {
            *p = m.transform_point3(*p);
        }
        if m.matrix3.determinant() < 0.0 {
            self.flip();
        }
    }

    pub fn flip(&mut self) {
        self.faces.iter_mut().for_each(|f| f.v.reverse());
    }

    pub fn append(&mut self, other: &Mesh) {
        let base = self.pos.len() as u32;
        self.pos.extend(&other.pos);
        self.faces.extend(other.faces.iter().map(|f| Face {
            v: f.v.iter().map(|i| i + base).collect(),
            attr: f.attr.clone(),
        }));
    }

    /// Drops repeated vertices inside faces, faces that collapse, and unused vertices.
    pub fn clean(&mut self) {
        self.faces.retain_mut(|f| {
            f.v.dedup();
            while f.v.len() > 1 && f.v.first() == f.v.last() {
                f.v.pop();
            }
            f.v.len() >= 3 && !f.v.iter().enumerate().any(|(i, v)| f.v[..i].contains(v))
        });
        let mut map = vec![u32::MAX; self.pos.len()];
        let mut pos = Vec::with_capacity(self.pos.len());
        for f in &mut self.faces {
            for i in &mut f.v {
                let m = &mut map[*i as usize];
                if *m == u32::MAX {
                    *m = pos.len() as u32;
                    pos.push(self.pos[*i as usize]);
                }
                *i = *m;
            }
        }
        self.pos = pos;
    }

    /// Merges vertices closer than `dist` (grid hash over the 27 neighbouring cells).
    pub fn weld(&mut self, dist: f64) {
        let cell = dist.max(1e-9);
        let key = |p: DVec3| (p / cell).floor().as_i64vec3();
        let mut grid: HashMap<glam::I64Vec3, Vec<u32>> = HashMap::default();
        let mut map = Vec::with_capacity(self.pos.len());
        for (i, &p) in self.pos.iter().enumerate() {
            let k = key(p);
            let mut hit = None;
            'search: for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        for &j in grid.get(&(k + glam::I64Vec3::new(x, y, z))).into_iter().flatten() {
                            if self.pos[j as usize].distance_squared(p) <= cell * cell {
                                hit = Some(j);
                                break 'search;
                            }
                        }
                    }
                }
            }
            map.push(hit.unwrap_or_else(|| {
                grid.entry(k).or_default().push(i as u32);
                i as u32
            }));
        }
        for f in &mut self.faces {
            f.v.iter_mut().for_each(|i| *i = map[*i as usize]);
        }
        self.clean();
    }

    /// Every edge shared by exactly two faces that traverse it in opposite directions.
    pub fn is_closed(&self) -> bool {
        let mut n: HashMap<Edge, (i32, i32)> = HashMap::default();
        for f in &self.faces {
            for (a, b) in ring(&f.v) {
                let e = n.entry(edge(a, b)).or_default();
                e.0 += 1;
                e.1 += if a < b { 1 } else { -1 };
            }
        }
        !self.faces.is_empty() && n.values().all(|&c| c == (2, 0))
    }

    /// Guards every boundary where outside data becomes a mesh.
    pub fn check(&self) -> Result<()> {
        if let Some(i) = self.pos.iter().position(|p| !p.is_finite()) {
            bail!("vertex {i} is not a finite position");
        }
        for (i, f) in self.faces.iter().enumerate() {
            if f.v.len() < 3 {
                bail!("face {i} has fewer than 3 vertices");
            }
            if let Some(v) = f.v.iter().find(|&&v| v as usize >= self.pos.len()) {
                bail!("face {i} uses vertex {v}, but there are only {} vertices", self.pos.len());
            }
        }
        Ok(())
    }
}

/// Consecutive pairs of a closed ring.
pub fn ring(v: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    (0..v.len()).map(|i| (v[i], v[(i + 1) % v.len()]))
}

/// Two axes spanning the plane with normal `n`, so that x × y = n.
pub fn plane_axes(n: DVec3) -> (DVec3, DVec3) {
    let n = if n == DVec3::ZERO { DVec3::Z } else { n };
    let x = n.any_orthonormal_vector();
    (x, n.cross(x))
}

/// Ear clipping; `holes` are the start indices of hole rings inside `pts`.
/// Collinear points are kept: they are set aside for earcut, which would drop them, and split back in.
pub fn triangulate_2d(pts: &[DVec2], holes: &[u32]) -> Vec<[u32; 3]> {
    let mut kept: Vec<u32> = vec![];
    let mut starts = vec![];
    let mut chains: Vec<(u32, Vec<u32>, u32)> = vec![];
    let ends = holes.iter().map(|&h| h as usize).chain([pts.len()]);
    let mut from = 0;
    for (r, to) in ends.enumerate() {
        let n = to - from;
        let straight = |i: usize| {
            let (a, p, b) = (pts[from + (i + n - 1) % n], pts[from + i], pts[from + (i + 1) % n]);
            let (u, v) = (p - a, b - p);
            u.perp_dot(v).abs() <= 1e-10 * u.length() * v.length() && u.dot(v) > 0.0
        };
        let mut corners: Vec<usize> = (0..n).filter(|&i| !straight(i)).collect();
        if corners.len() < 3 {
            corners = (0..n).collect();
        }
        if r > 0 {
            starts.push(kept.len() as u32);
        }
        for (k, &i) in corners.iter().enumerate() {
            let j = corners[(k + 1) % corners.len()];
            kept.push((from + i) as u32);
            let skipped: Vec<u32> = (1..(j + n - i) % n).map(|s| (from + (i + s) % n) as u32).collect();
            if !skipped.is_empty() {
                chains.push(((from + i) as u32, skipped, (from + j) as u32));
            }
        }
        from = to;
    }
    let mut out: Vec<u32> = vec![];
    earcut::Earcut::new().earcut(kept.iter().map(|&i| pts[i as usize]).map(|p| [p.x, p.y]), &starts, &mut out);
    let mut tris: Vec<[u32; 3]> = out.as_chunks::<3>().0.iter().map(|t| t.map(|i| kept[i as usize])).collect();
    for (a, mut chain, b) in chains {
        let found = tris.iter().enumerate().find_map(|(t, tri)| {
            (0..3).find_map(|k| {
                let (x, y, z) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
                ((x, y) == (a, b) || (x, y) == (b, a)).then_some((t, x, y, z))
            })
        });
        let Some((t, x, y, z)) = found else { continue };
        if x == b {
            chain.reverse();
        }
        tris.swap_remove(t);
        let mut last = x;
        for p in chain.into_iter().chain([y]) {
            tris.push([last, p, z]);
            last = p;
        }
    }
    tris
}
