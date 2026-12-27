//! Polygon mesh: n-gon faces over shared vertices. Adjacency is derived on demand.
use anyhow::{Result, bail};
use glam::{DAffine3, DVec2, DVec3};
use rayon::prelude::*;
use rustc_hash::FxHashMap as HashMap;
use smallvec::SmallVec;
use std::collections::BTreeSet;
use std::sync::Arc;

/// What a face carries through every operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attr {
    /// Semantic names such as `extrude1.cap`; they survive topology changes, indices do not.
    pub tags: BTreeSet<String>,
    pub material: Option<String>,
}

/// Triangles and quads live inside the face itself: no allocation, no detour through memory.
pub type Ring = SmallVec<[u32; 4]>;

#[derive(Clone, Debug)]
pub struct Face {
    /// Counter-clockwise seen from outside, at least 3 distinct vertices, no holes.
    pub v: Ring,
    pub attr: Arc<Attr>,
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub pos: Vec<DVec3>,
    pub faces: Vec<Face>,
    /// Known to be a closed surface that does not pass through itself, so nobody has to prove it again.
    pub clean: bool,
}

pub type Edge = (u32, u32);

/// Undirected edge key.
pub fn edge(a: u32, b: u32) -> Edge {
    if a < b { (a, b) } else { (b, a) }
}

/// Memoised "same attributes plus this tag", so faces keep sharing one allocation.
#[derive(Default)]
#[allow(clippy::type_complexity)]
pub struct Tagger {
    all: HashMap<(*const Attr, String), Tagged>,
    /// Neighbours are mostly alike.
    last: Option<(String, Tagged)>,
}

/// The attributes before and after. The first are kept because that keeps their address unique.
type Tagged = (Arc<Attr>, Arc<Attr>);

impl Tagger {
    pub fn add(&mut self, attr: &Arc<Attr>, tag: &str) -> Arc<Attr> {
        if let Some((t, (from, to))) = &self.last
            && Arc::ptr_eq(from, attr) && t == tag
        {
            return to.clone();
        }
        let new = self.all.entry((Arc::as_ptr(attr), tag.to_string())).or_insert_with(|| {
            let mut a = (**attr).clone();
            a.tags.insert(tag.to_string());
            (attr.clone(), Arc::new(a))
        });
        self.last = Some((tag.to_string(), new.clone()));
        new.1.clone()
    }
}

impl Mesh {
    pub fn vert(&mut self, p: DVec3) -> u32 {
        self.pos.push(p);
        (self.pos.len() - 1) as u32
    }

    pub fn face(&mut self, v: impl AsRef<[u32]>, attr: &Arc<Attr>) {
        self.faces.push(Face { v: Ring::from_slice(v.as_ref()), attr: attr.clone() });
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

    pub fn edges(&self) -> Edges {
        Edges::new(self.pos.len(), self.faces.iter().map(|f| &f.v[..]))
    }

    /// Faces around each vertex.
    pub fn around(&self) -> Lists {
        Lists::new(self.pos.len(), self.faces.iter().enumerate().flat_map(|(i, f)| f.v.iter().map(move |&v| (v, i as u32))))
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
        let part = |first: usize, faces: &[Face]| {
            let mut out = Vec::with_capacity(faces.len() * 2);
            for (i, f) in faces.iter().enumerate() {
                out.extend(self.triangulate(f).into_iter().map(|t| (t, (first + i) as u32)));
            }
            out
        };
        if self.faces.len() < 2 * CHUNK {
            return part(0, &self.faces);
        }
        self.faces.par_chunks(CHUNK).enumerate().map(|(i, c)| part(i * CHUNK, c)).collect::<Vec<_>>().concat()
    }

    pub fn triangulate(&self, f: &Face) -> SmallVec<[[u32; 3]; 2]> {
        let v = &f.v;
        if v.len() == 3 {
            return smallvec::smallvec![[v[0], v[1], v[2]]];
        }
        let n = self.normal(f);
        let convex = (0..v.len()).all(|i| {
            let [a, b, c] = [i, (i + 1) % v.len(), (i + 2) % v.len()].map(|k| self.pos[v[k] as usize]);
            (b - a).cross(c - b).dot(n) >= 0.0
        });
        if convex && v.len() > 4 && (0..v.len()).all(|i| {
            // Without corners in a line a fan is as good as anything, and quick.
            let [a, b, c] = [i, (i + 1) % v.len(), (i + 2) % v.len()].map(|k| self.pos[v[k] as usize]);
            let (u, w) = (b - a, c - b);
            u.cross(w).dot(n) > 1e-9 * u.length() * w.length()
        }) {
            return (1..v.len() - 1).map(|i| [v[0], v[i], v[i + 1]]).collect();
        }
        if v.len() == 4 && convex {
            // Shorter diagonal gives better-shaped triangles.
            let p = |k: usize| self.pos[v[k] as usize];
            return if p(0).distance_squared(p(2)) <= p(1).distance_squared(p(3)) {
                smallvec::smallvec![[v[0], v[1], v[2]], [v[0], v[2], v[3]]]
            } else {
                smallvec::smallvec![[v[1], v[2], v[3]], [v[1], v[3], v[0]]]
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
        !self.faces.is_empty() && self.edges().iter().all(|(_, u)| matches!(u, [a, b] if a.forward() != b.forward()))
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

/// Work on this many faces or vertices is worth a thread of its own.
pub const CHUNK: usize = 8192;

/// `f(0)`, `f(1)` and so on. Other cores help if the work, counted in faces or vertices, is worth waking them:
/// that alone takes longer than a small mesh needs from start to end.
pub fn each<R: Send>(n: usize, work: usize, f: impl Fn(usize) -> R + Sync + Send) -> Vec<R> {
    if work < CHUNK || n < 2 { (0..n).map(f).collect() } else { (0..n).into_par_iter().map(f).collect() }
}

/// One face using an edge.
#[derive(Clone, Copy, Debug, Default)]
pub struct Use(u32);

impl Use {
    pub fn face(self) -> usize {
        (self.0 >> 1) as usize
    }
    /// Whether the face runs from the smaller vertex to the larger.
    pub fn forward(self) -> bool {
        self.0 & 1 == 1
    }
}

/// Undirected edges, sorted, with the faces using them. Two faces means manifold.
/// Edges are gathered by their smaller vertex, which has few of them: linear time without hashing.
pub struct Edges {
    /// First edge of each vertex.
    first: Vec<u32>,
    pub list: Vec<Edge>,
    /// First use of each edge.
    from: Vec<u32>,
    uses: Vec<Use>,
}

impl Edges {
    pub fn new<'a>(verts: usize, rings: impl Iterator<Item = &'a [u32]> + Clone) -> Edges {
        let mut slot = vec![0u32; verts + 1];
        for r in rings.clone() {
            for (a, b) in ring(r) {
                slot[a.min(b) as usize + 1] += 1;
            }
        }
        for i in 0..verts {
            slot[i + 1] += slot[i];
        }
        let total = slot[verts] as usize;
        let mut half = vec![(0u32, Use(0)); total];
        let mut next = slot.clone();
        for (f, r) in rings.enumerate() {
            for (a, b) in ring(r) {
                let at = &mut next[a.min(b) as usize];
                half[*at as usize] = (a.max(b), Use((f as u32) << 1 | (a < b) as u32));
                *at += 1;
            }
        }
        let mut e = Edges {
            first: Vec::with_capacity(verts + 1),
            list: Vec::with_capacity(total / 2 + 1),
            from: Vec::with_capacity(total / 2 + 2),
            uses: Vec::with_capacity(total),
        };
        for v in 0..verts {
            e.first.push(e.list.len() as u32);
            let own = &mut half[slot[v] as usize..slot[v + 1] as usize];
            own.sort_by_key(|h| h.0);
            for (i, &(to, u)) in own.iter().enumerate() {
                if i == 0 || own[i - 1].0 != to {
                    e.list.push((v as u32, to));
                    e.from.push(e.uses.len() as u32);
                }
                e.uses.push(u);
            }
        }
        e.first.push(e.list.len() as u32);
        e.from.push(e.uses.len() as u32);
        e
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Position of an edge in the list.
    pub fn index(&self, (a, b): Edge) -> Option<usize> {
        let (a, b) = edge(a, b);
        let from = self.first[a as usize] as usize;
        let own = &self.list[from..self.first[a as usize + 1] as usize];
        own.binary_search_by_key(&b, |e| e.1).ok().map(|i| from + i)
    }

    pub fn users(&self, i: usize) -> &[Use] {
        &self.uses[self.from[i] as usize..self.from[i + 1] as usize]
    }

    /// Faces using an edge; none if it does not exist.
    pub fn of(&self, e: Edge) -> &[Use] {
        self.index(e).map_or(&[], |i| self.users(i))
    }

    pub fn iter(&self) -> impl Iterator<Item = (Edge, &[Use])> + Clone + '_ {
        self.list.iter().enumerate().map(|(i, e)| (*e, self.users(i)))
    }
}

/// Lists of numbers, one after the other in memory: `of(i)` is the list of `i`.
pub struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    /// Collects (list, item) pairs, keeping their order inside each list.
    pub fn new(count: usize, pairs: impl Iterator<Item = (u32, u32)> + Clone) -> Lists {
        let mut start = vec![0u32; count + 1];
        pairs.clone().for_each(|(l, _)| start[l as usize + 1] += 1);
        for i in 0..count {
            start[i + 1] += start[i];
        }
        let mut items = vec![0; start[count] as usize];
        let mut next = start.clone();
        for (l, x) in pairs {
            items[next[l as usize] as usize] = x;
            next[l as usize] += 1;
        }
        Lists { start, items }
    }

    pub fn of(&self, i: usize) -> &[u32] {
        &self.items[self.start[i] as usize..self.start[i + 1] as usize]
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
