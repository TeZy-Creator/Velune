use super::*;
use crate::doc::euler;
use crate::mesh::{Edge, Edges, Face, Ring, Tagger, edge, plane_axes, ring, triangulate_2d};
use crate::op::{Axis, Keep};
use crate::select::Select;
use std::collections::{BTreeSet, HashSet};

pub fn transform(
    input: &Mesh,
    select: &Select,
    translate: V3,
    rotate: V3,
    scale: V3,
    pivot: Option<V3>,
) -> Result<Mesh> {
    let (t, r, s) = (vec3(translate, "translate")?, vec3(rotate, "rotate")?, vec3(scale, "scale")?);
    let verts = super::verts(select, input)?;
    let pivot = match pivot {
        Some(p) => vec3(p, "pivot")?,
        None => {
            let (mut lo, mut hi) = (DVec3::MAX, DVec3::MIN);
            for &v in &verts {
                lo = lo.min(input.pos[v as usize]);
                hi = hi.max(input.pos[v as usize]);
            }
            (lo + hi) / 2.0
        }
    };
    let q = euler(r);
    let mut m = input.clone();
    let mut moved = vec![false; m.pos.len()];
    for &v in &verts {
        moved[v as usize] = true;
        m.pos[v as usize] = pivot + t + q * (s * (input.pos[v as usize] - pivot));
    }
    if s.x * s.y * s.z < 0.0 {
        for f in &mut m.faces {
            if f.v.iter().all(|&v| moved[v as usize]) {
                f.v.reverse();
            }
        }
    }
    Ok(m)
}

/// Directed edges of the selected faces whose opposite is not among them, in face order.
pub(super) fn outline_edges(m: &Mesh, faces: &[u32]) -> Vec<(u32, u32, u32)> {
    let inside: HashSet<(u32, u32)> = faces.iter().flat_map(|&f| ring(&m.faces[f as usize].v)).collect();
    faces
        .iter()
        .flat_map(|&f| ring(&m.faces[f as usize].v).map(move |(a, b)| (a, b, f)))
        .filter(|&(a, b, _)| !inside.contains(&(b, a)))
        .collect()
}

/// Groups of faces connected through shared edges, keeping only neighbours `same` accepts.
pub(super) fn components(m: &Mesh, faces: &[u32], same: impl Fn(u32, u32) -> bool) -> Vec<Vec<u32>> {
    // Vertices are renumbered, so that a few faces of a large mesh cost only what they are.
    let mut near: FxMap<u32, u32> = FxMap::default();
    let few = faces.len() * 8 < m.pos.len();
    let mut rings: Vec<Ring> = vec![];
    for &f in faces {
        rings.push(m.faces[f as usize].v.iter().map(|&v| if few { let n = near.len() as u32; *near.entry(v).or_insert(n) } else { v }).collect());
    }
    let edges = Edges::new(if few { near.len() } else { m.pos.len() }, rings.iter().map(|r| &r[..]));
    let mut seen = vec![false; faces.len()];
    let mut out = vec![];
    for i in 0..faces.len() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let mut group = vec![i];
        let mut k = 0;
        while k < group.len() {
            for (a, b) in ring(&rings[group[k]]) {
                for h in edges.of((a, b)).iter().map(|u| u.face()) {
                    if !seen[h] && same(faces[i], faces[h]) {
                        seen[h] = true;
                        group.push(h);
                    }
                }
            }
            k += 1;
        }
        out.push(group.into_iter().map(|g| faces[g]).collect());
    }
    out
}

pub fn extrude(
    node: &str,
    input: &Mesh,
    select: &Select,
    distance: f64,
    direction: Option<V3>,
    individual: bool,
    taper: f64,
) -> Result<Mesh> {
    finite(distance, "distance")?;
    finite(taper, "taper")?;
    if taper < 0.0 {
        bail!("taper cannot be negative");
    }
    let direction = match direction {
        Some(d) => {
            let d = vec3(d, "direction")?.normalize_or_zero();
            if d == DVec3::ZERO {
                bail!("direction must not be zero");
            }
            Some(d)
        }
        None => None,
    };
    let faces = select.faces(input)?;
    let regions = if individual {
        faces.iter().map(|&f| vec![f]).collect()
    } else {
        components(input, &faces, |_, _| true)
    };
    let corners: usize = faces.iter().map(|&f| input.faces[f as usize].v.len()).sum();
    cap((input.faces.len() + corners) as f64)?;
    let normals = input.vertex_normals();
    let mut m = input.clone();
    let (mut cap_tag, mut fresh) = (Tagger::default(), Fresh::default());
    for region in regions {
        let border = outline_edges(input, &region);
        let verts: BTreeSet<u32> = region.iter().flat_map(|&f| input.faces[f as usize].v.clone()).collect();
        let area: DVec3 = region.iter().map(|&f| input.area_vec(&input.faces[f as usize])).sum();
        let dir = direction.unwrap_or(area.normalize_or_zero());
        // A closed shell has no sides: inflate it along its own normals.
        let shell = border.is_empty() && direction.is_none();
        if !shell && dir == DVec3::ZERO {
            bail!("the selected faces point in all directions; give `direction` or use individual: true");
        }
        let centre = verts.iter().map(|&v| input.pos[v as usize]).sum::<DVec3>() / verts.len() as f64;
        let moved_centre = if shell { centre } else { centre + dir * distance };
        let copy: BTreeMap<u32, u32> = verts
            .into_iter()
            .map(|v| {
                let p = input.pos[v as usize] + if shell { normals[v as usize] } else { dir } * distance;
                (v, m.vert(moved_centre + (p - moved_centre) * taper))
            })
            .collect();
        for &f in &region {
            let face = &mut m.faces[f as usize];
            face.v.iter_mut().for_each(|v| *v = copy[v]);
            face.attr = cap_tag.add(&face.attr, &format!("{node}.cap"));
        }
        for (a, b, f) in border {
            let attr = fresh.get(node, "side", &input.faces[f as usize].attr);
            m.face([a, b, copy[&b], copy[&a]], &attr);
        }
    }
    m.clean();
    Ok(m)
}

/// Offset of a corner by distance 1 from both adjacent edges, inside the face with normal `n`.
pub(super) fn mitre(prev: DVec3, at: DVec3, next: DVec3, n: DVec3) -> DVec3 {
    let n1 = n.cross(at - prev).normalize_or_zero();
    let n2 = n.cross(next - at).normalize_or_zero();
    let k = 1.0 + n1.dot(n2);
    if k < 1e-6 { n1 } else { (n1 + n2) / k }
}

pub fn inset(node: &str, input: &Mesh, select: &Select, width: f64, depth: f64) -> Result<Mesh> {
    positive(width, "width")?;
    finite(depth, "depth")?;
    let faces = select.faces(input)?;
    let corners: usize = faces.iter().map(|&f| input.faces[f as usize].v.len()).sum();
    cap((input.faces.len() + corners) as f64)?;
    let mut m = input.clone();
    let (mut inner_tag, mut fresh) = (Tagger::default(), Fresh::default());
    for f in faces {
        let face = &input.faces[f as usize];
        let n = input.normal(face);
        let c = input.center(face);
        let p: Vec<DVec3> = face.v.iter().map(|&i| input.pos[i as usize]).collect();
        let k = p.len();
        let room = (0..k)
            .map(|i| {
                let d = (p[(i + 1) % k] - p[i]).normalize_or_zero();
                (c - p[i]).reject_from_normalized(d).length()
            })
            .fold(f64::MAX, f64::min);
        let w = width.min(0.98 * room);
        if w < 1e-12 || n == DVec3::ZERO {
            bail!("face {f} is too thin to inset (its centre lies on an edge); triangulate or select other faces");
        }
        let inner: Vec<u32> = (0..k)
            .map(|i| {
                let o = mitre(p[(i + k - 1) % k], p[i], p[(i + 1) % k], n);
                m.vert(p[i] + o * w - n * depth)
            })
            .collect();
        let border = fresh.get(node, "border", &face.attr);
        for i in 0..k {
            let j = (i + 1) % k;
            m.face([face.v[i], face.v[j], inner[j], inner[i]], &border);
        }
        let target = &mut m.faces[f as usize];
        target.v = inner.into();
        target.attr = inner_tag.add(&face.attr, &format!("{node}.inner"));
    }
    Ok(m)
}

pub fn subdivide(input: &Mesh, levels: u32, smooth: bool, crease: Option<&Select>) -> Result<Mesh> {
    let levels = at_least(levels, 1, "levels")?;
    let corners: usize = input.faces.iter().map(|f| f.v.len()).sum();
    cap(corners as f64 * 4f64.powi(levels.min(32) as i32 - 1))?;
    let mut creases: HashSet<Edge> = match crease {
        Some(s) => s.edges(input)?.into_iter().collect(),
        None => HashSet::new(),
    };
    let mut m = input.clone();
    for _ in 0..levels {
        (m, creases) = subdivide_once(&m, smooth, &creases);
    }
    Ok(m)
}

fn subdivide_once(m: &Mesh, smooth: bool, creases: &HashSet<Edge>) -> (Mesh, HashSet<Edge>) {
    let table = m.edges();
    let face_points: Vec<DVec3> = m.faces.iter().map(|f| m.center(f)).collect();
    let edges: Vec<(Edge, usize, DVec3)> = // (edge, face count, sum of face points)
        table.iter().map(|(e, u)| (e, u.len(), u.iter().map(|u| face_points[u.face()]).sum())).collect();
    let sharp: Vec<bool> = edges.iter().map(|(e, n, _)| *n != 2 || (!creases.is_empty() && creases.contains(e))).collect();
    let nv = m.pos.len();
    let mut out = Mesh { pos: m.pos.clone(), ..Default::default() };
    if smooth {
        let mut face_sum = vec![(DVec3::ZERO, 0usize); nv];
        for (f, face) in m.faces.iter().enumerate() {
            for &v in &face.v {
                face_sum[v as usize].0 += face_points[f];
                face_sum[v as usize].1 += 1;
            }
        }
        let mut mids = vec![(DVec3::ZERO, 0usize); nv];
        let mut hard = vec![(DVec3::ZERO, 0usize); nv];
        for (i, &(e, _, _)) in edges.iter().enumerate() {
            let (a, b) = (m.pos[e.0 as usize], m.pos[e.1 as usize]);
            for (v, other) in [(e.0, b), (e.1, a)] {
                mids[v as usize].0 += (a + b) / 2.0;
                mids[v as usize].1 += 1;
                if sharp[i] {
                    hard[v as usize].0 += other;
                    hard[v as usize].1 += 1;
                }
            }
        }
        for v in 0..nv {
            let p = m.pos[v];
            let n = mids[v].1 as f64;
            out.pos[v] = match hard[v].1 {
                _ if n == 0.0 => p,
                0 | 1 => (face_sum[v].0 / face_sum[v].1 as f64 + 2.0 * mids[v].0 / n + (n - 3.0) * p) / n,
                2 => (hard[v].0 + 6.0 * p) / 8.0,
                _ => p,
            };
        }
    }
    let first_face = out.pos.len() as u32;
    out.pos.extend(&face_points);
    let first_edge = out.pos.len() as u32;
    let mut child = HashSet::new();
    for (i, &(e, _, faces)) in edges.iter().enumerate() {
        let ends = m.pos[e.0 as usize] + m.pos[e.1 as usize];
        let p = out.vert(if smooth && !sharp[i] { (ends + faces) / 4.0 } else { ends / 2.0 });
        if !creases.is_empty() && creases.contains(&e) {
            child.insert(edge(e.0, p));
            child.insert(edge(e.1, p));
        }
    }
    out.faces.reserve(m.faces.iter().map(|f| f.v.len()).sum());
    for (f, face) in m.faces.iter().enumerate() {
        let k = face.v.len();
        let mid = |i: usize| first_edge + table.index((face.v[i], face.v[(i + 1) % k])).expect("an edge of this mesh") as u32;
        let mut prev = mid(k - 1);
        for i in 0..k {
            let next = mid(i);
            out.face([face.v[i], next, first_face + f as u32, prev], &face.attr);
            prev = next;
        }
    }
    (out, child)
}

fn point_in(p: DVec2, poly: &[DVec2]) -> bool {
    let mut hit = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            hit = !hit;
        }
    }
    hit
}

fn segment_distance(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    let t = ((p - a).dot(b - a) / (b - a).length_squared().max(1e-300)).clamp(0.0, 1.0);
    p.distance(a.lerp(b, t))
}

pub fn cut(node: &str, input: &Mesh, origin: V3, normal: V3, keep: Keep) -> Result<Mesh> {
    let o = vec3(origin, "origin")?;
    let n = vec3(normal, "normal")?.normalize_or_zero();
    if n == DVec3::ZERO {
        bail!("normal must not be zero");
    }
    cap(input.faces.len() as f64 * 2.0)?;
    let size = input.bounds().map_or(1.0, |(a, b)| (b - a).length()).max(1.0);
    let eps = 1e-9 * size;
    let mut m = Mesh { pos: input.pos.clone(), ..Default::default() };
    let mut d: Vec<f64> = m.pos.iter().map(|&p| (p - o).dot(n)).map(|d| if d.abs() <= eps { 0.0 } else { d }).collect();
    let mut split: HashMap<Edge, u32> = HashMap::new();
    for face in &input.faces {
        let mut r = vec![];
        for (a, b) in ring(&face.v) {
            r.push(a);
            if d[a as usize] * d[b as usize] < 0.0 {
                let e = edge(a, b);
                let v = *split.entry(e).or_insert_with(|| {
                    let (i, j) = (e.0 as usize, e.1 as usize);
                    let p = input.pos[i].lerp(input.pos[j], d[i] / (d[i] - d[j]));
                    d.push(0.0);
                    m.vert(p)
                });
                r.push(v);
            }
        }
        let crosses = r.iter().any(|&v| d[v as usize] > 0.0) && r.iter().any(|&v| d[v as usize] < 0.0);
        if !crosses {
            m.face(r, &face.attr);
            continue;
        }
        // Chords: consecutive on-plane points along the intersection line that run through the face.
        let fnorm = input.normal(face);
        let (x, y) = plane_axes(fnorm);
        let flat = |p: DVec3| DVec2::new(p.dot(x), p.dot(y));
        let poly: Vec<DVec2> = r.iter().map(|&v| flat(m.pos[v as usize])).collect();
        let line = fnorm.cross(n);
        let mut on: Vec<u32> = r.iter().copied().filter(|&v| d[v as usize] == 0.0).collect();
        on.sort_by(|&a, &b| m.pos[a as usize].dot(line).total_cmp(&m.pos[b as usize].dot(line)));
        let mut parts = vec![r.clone()];
        for w in on.windows(2) {
            let mid = (m.pos[w[0] as usize] + m.pos[w[1] as usize]) / 2.0;
            let on_border = ring(&r).any(|(a, b)| segment_distance(mid, m.pos[a as usize], m.pos[b as usize]) <= eps);
            if on_border || !point_in(flat(mid), &poly) {
                continue;
            }
            let Some(k) = parts.iter().position(|q| q.contains(&w[0]) && q.contains(&w[1])) else { continue };
            let q = parts.swap_remove(k);
            let i = q.iter().position(|&v| v == w[0]).unwrap_or(0);
            let mut q: Vec<u32> = q[i..].iter().chain(&q[..i]).copied().collect();
            let j = q.iter().position(|&v| v == w[1]).unwrap_or(0);
            let mut second = q.split_off(j);
            second.push(q[0]);
            q.push(second[0]);
            parts.push(q);
            parts.push(second);
        }
        for q in parts {
            m.face(q, &face.attr);
        }
    }
    let sign = match keep {
        Keep::Both => {
            m.clean();
            return Ok(m);
        }
        Keep::Above => 1.0,
        Keep::Below => -1.0,
    };
    let (kept, dropped): (Vec<Face>, Vec<Face>) = std::mem::take(&mut m.faces).into_iter().partition(|f| {
        if f.v.iter().all(|&v| d[v as usize] == 0.0) {
            // A face in the plane stays only if it bounds the kept side.
            m.normal(f).dot(n) * sign < 0.0
        } else {
            f.v.iter().all(|&v| d[v as usize] * sign >= 0.0)
        }
    });
    if kept.is_empty() {
        bail!("nothing is left on the kept side of the plane; check origin and normal");
    }
    let dropped_edges: HashSet<(u32, u32)> = dropped.iter().flat_map(|f| ring(&f.v)).collect();
    let kept_edges: HashSet<(u32, u32)> = kept.iter().flat_map(|f| ring(&f.v)).collect();
    let mut border = vec![];
    let mut material = None;
    for f in &kept {
        for (a, b) in ring(&f.v) {
            if d[a as usize] == 0.0
                && d[b as usize] == 0.0
                && !kept_edges.contains(&(b, a))
                && dropped_edges.contains(&(b, a))
            {
                material.get_or_insert_with(|| f.attr.clone());
                border.push((b, a));
            }
        }
    }
    m.faces = kept;
    if let Some(src) = material {
        let attr = Fresh::default().get(node, "cut", &src);
        cap_loops(&mut m, loops(&border), -n * sign, &attr)?;
    }
    m.clean();
    Ok(m)
}

/// Closes planar loops with normal `n`; clockwise loops are holes in the smallest outline around them.
fn cap_loops(m: &mut Mesh, loops: Vec<Vec<u32>>, n: DVec3, attr: &Arc<Attr>) -> Result<()> {
    let (x, y) = plane_axes(n);
    let flat: Vec<Vec<DVec2>> = loops
        .iter()
        .map(|l| l.iter().map(|&v| DVec2::new(m.pos[v as usize].dot(x), m.pos[v as usize].dot(y))).collect())
        .collect();
    let area: Vec<f64> = flat.iter().map(|p| signed_area(p)).collect();
    let mut holes: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for h in (0..loops.len()).filter(|&i| area[i] < 0.0) {
        let outer = (0..loops.len())
            .filter(|&i| area[i] > -area[h] && point_in(flat[h][0], &flat[i]))
            .min_by(|&a, &b| area[a].total_cmp(&area[b]));
        if let Some(o) = outer {
            holes.entry(o).or_default().push(h);
        }
    }
    for i in (0..loops.len()).filter(|&i| area[i] > 0.0 && loops[i].len() > 2) {
        let Some(inner) = holes.get(&i) else {
            m.face(loops[i].clone(), attr);
            continue;
        };
        let mut pts = flat[i].clone();
        let mut ids = loops[i].clone();
        let mut starts = vec![];
        for &h in inner {
            starts.push(pts.len() as u32);
            pts.extend(&flat[h]);
            ids.extend(&loops[h]);
        }
        let tris = triangulate_2d(&pts, &starts);
        if tris.len() != pts.len() + 2 * inner.len() - 2 {
            bail!("could not close the cut; move the plane slightly");
        }
        for t in tris {
            m.face(t.map(|k| ids[k as usize]), attr);
        }
    }
    Ok(())
}

pub fn delete(input: &Mesh, select: &Select) -> Result<Mesh> {
    let gone: HashSet<u32> = select.faces(input)?.into_iter().collect();
    let mut m = input.clone();
    let mut i = 0;
    m.faces.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
    m.clean();
    Ok(m)
}

pub fn bridge(node: &str, input: &Mesh, from: &Select, to: &Select) -> Result<Mesh> {
    let (a, b) = (from.faces(input)?, to.faces(input)?);
    let gone: HashSet<u32> = a.iter().chain(&b).copied().collect();
    if gone.len() != a.len() + b.len() {
        bail!("bridge `from` and `to` select some of the same faces");
    }
    let outline = |faces: &[u32], name: &str| -> Result<Vec<u32>> {
        let edges: Vec<(u32, u32)> = outline_edges(input, faces).iter().map(|e| (e.0, e.1)).collect();
        let mut l = loops(&edges);
        if l.len() != 1 || l[0].len() != edges.len() {
            bail!("`{name}` must select one region with a single outline, found {} loops", l.len());
        }
        Ok(l.remove(0))
    };
    let (p, q) = (outline(&a, "from")?, outline(&b, "to")?);
    let n = p.len();
    if q.len() != n {
        bail!("outlines differ: `from` has {n} edges, `to` has {}; make them equal (same segments)", q.len());
    }
    if n > 5000 {
        bail!("bridge outlines are limited to 5000 edges");
    }
    if p.iter().any(|v| q.contains(v)) {
        bail!("`from` and `to` must not touch each other");
    }
    let cost = |s: usize| -> f64 {
        (0..n).map(|i| input.pos[p[i] as usize].distance_squared(input.pos[q[(s + n - i) % n] as usize])).sum()
    };
    let costs: Vec<f64> = (0..n).map(cost).collect();
    let s = (0..n).min_by(|&i, &j| costs[i].total_cmp(&costs[j])).unwrap_or(0);
    let mut m = input.clone();
    let mut i = 0;
    m.faces.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
    let attr = Fresh::default().get(node, "bridge", &input.faces[a[0] as usize].attr);
    for i in 0..n {
        let k = (s + n - i) % n;
        m.face([p[i], p[(i + 1) % n], q[(k + n - 1) % n], q[k]], &attr);
    }
    m.clean();
    Ok(m)
}

pub fn solidify(node: &str, input: &Mesh, thickness: f64) -> Result<Mesh> {
    positive(thickness, "thickness")?;
    let all: Vec<u32> = (0..input.faces.len() as u32).collect();
    let border = outline_edges(input, &all);
    cap((input.faces.len() * 2 + border.len()) as f64)?;
    // Angle-weighted normals: independent of how a flat side is split into faces.
    let normals: Vec<DVec3> = input.faces.iter().map(|f| input.normal(f)).collect();
    let mut sum = vec![DVec3::ZERO; input.pos.len()];
    let corners = |f: &Face| -> Vec<(usize, f64)> {
        let k = f.v.len();
        (0..k)
            .map(|i| {
                let [a, b, c] = [f.v[(i + k - 1) % k], f.v[i], f.v[(i + 1) % k]].map(|v| input.pos[v as usize]);
                (f.v[i] as usize, (a - b).angle_between(c - b))
            })
            .map(|(v, a)| (v, if a.is_finite() { a } else { 0.0 }))
            .collect()
    };
    for (f, face) in input.faces.iter().enumerate() {
        for (v, a) in corners(face) {
            sum[v] += normals[f] * a;
        }
    }
    let sum: Vec<DVec3> = sum.iter().map(|n| n.normalize_or_zero()).collect();
    let mut cos = vec![(0.0, 0.0); input.pos.len()];
    for (f, face) in input.faces.iter().enumerate() {
        for (v, a) in corners(face) {
            cos[v].0 += normals[f].dot(sum[v]) * a;
            cos[v].1 += a;
        }
    }
    let mut m = input.clone();
    let base = m.pos.len() as u32;
    for (v, &p) in input.pos.iter().enumerate() {
        let c: f64 = if cos[v].1 > 0.0 { cos[v].0 / cos[v].1 } else { 1.0 };
        m.vert(p - sum[v] * thickness / c.max(1.0 / 3.0));
    }
    let (mut outer, mut fresh) = (Tagger::default(), Fresh::default());
    for f in &mut m.faces {
        f.attr = outer.add(&f.attr, &format!("{node}.outer"));
    }
    for face in &input.faces {
        let attr = fresh.get(node, "inner", &face.attr);
        m.face(face.v.iter().rev().map(|v| v + base).collect::<Vec<_>>(), &attr);
    }
    for (a, b, f) in border {
        let attr = fresh.get(node, "rim", &input.faces[f as usize].attr);
        m.face([b, a, a + base, b + base], &attr);
    }
    m.clean();
    Ok(m)
}

pub fn mirror(input: &Mesh, axis: Axis, offset: f64, merge: bool) -> Result<Mesh> {
    finite(offset, "offset")?;
    cap(input.faces.len() as f64 * 2.0)?;
    let a = match axis {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Z => 2,
    };
    let size = input.bounds().map_or(1.0, |(a, b)| (b - a).length()).max(1.0);
    let on: Vec<bool> = input.pos.iter().map(|p| merge && (p[a] - offset).abs() <= 1e-6 * size).collect();
    let mut m = Mesh { pos: input.pos.clone(), ..Default::default() };
    let twin: Vec<u32> = (0..input.pos.len())
        .map(|i| {
            if on[i] {
                m.pos[i][a] = offset;
                i as u32
            } else {
                let mut p = input.pos[i];
                p[a] = 2.0 * offset - p[a];
                m.vert(p)
            }
        })
        .collect();
    let faces: Vec<&Face> = input.faces.iter().filter(|f| !f.v.iter().all(|&v| on[v as usize])).collect();
    for f in &faces {
        m.face(f.v.clone(), &f.attr);
    }
    for f in &faces {
        m.face(f.v.iter().rev().map(|&v| twin[v as usize]).collect::<Vec<_>>(), &f.attr);
    }
    if m.faces.is_empty() {
        bail!("every face lies in the mirror plane; change offset or set merge: false");
    }
    m.clean();
    Ok(m)
}

pub fn repair(node: &str, input: &Mesh, weld: f64, fill_holes: bool) -> Result<Mesh> {
    finite(weld, "weld")?;
    let mut m = input.clone();
    if weld > 0.0 {
        m.weld(weld);
    } else {
        m.clean();
    }
    let mut seen = HashSet::new();
    m.faces.retain(|f| {
        let mut k = f.v.clone();
        k.sort_unstable();
        seen.insert(k)
    });
    orient(&mut m);
    if fill_holes {
        let all: Vec<u32> = (0..m.faces.len() as u32).collect();
        let border = outline_edges(&m, &all);
        let edges: Vec<(u32, u32)> = border.iter().map(|e| (e.1, e.0)).collect();
        let owner: HashMap<(u32, u32), u32> = border.iter().map(|e| ((e.1, e.0), e.2)).collect();
        let mut fresh = Fresh::default();
        for l in loops(&edges).into_iter().filter(|l| l.len() > 2) {
            let src = m.faces[owner[&(l[0], l[1])] as usize].attr.clone();
            let attr = fresh.get(node, "surface", &src);
            let face = Face { v: Ring::from_slice(&l), attr: attr.clone() };
            let (c, n) = (m.center(&face), m.normal(&face));
            let off = l.iter().map(|&v| (m.pos[v as usize] - c).dot(n).abs()).fold(0.0, f64::max);
            let radius = l.iter().map(|&v| m.pos[v as usize].distance(c)).fold(0.0, f64::max);
            if off > 0.05 * radius {
                for t in m.triangulate(&face) {
                    m.face(t, &attr);
                }
            } else {
                m.faces.push(face);
            }
        }
    }
    // Closed shells face outward, except cavities: an inward shell inside another one is meant to be hollow space.
    let all: Vec<u32> = (0..m.faces.len() as u32).collect();
    let shells: Vec<(Vec<u32>, Mesh)> = components(&m, &all, |_, _| true)
        .into_iter()
        .map(|part| {
            let mut s = Mesh { pos: vec![], ..Default::default() };
            let mut map = HashMap::new();
            for &f in &part {
                let f = &m.faces[f as usize];
                let v = f.v.iter().map(|&v| *map.entry(v).or_insert_with(|| s.vert(m.pos[v as usize]))).collect::<Vec<_>>();
                s.face(v, &f.attr);
            }
            (part, s)
        })
        .collect();
    let inward: Vec<bool> = shells.iter().map(|(_, s)| s.is_closed() && s.volume() < 0.0).collect();
    for (i, (part, s)) in shells.iter().enumerate().filter(|(i, _)| inward[*i]) {
        if !shells.iter().enumerate().any(|(j, (_, o))| j != i && !inward[j] && o.is_closed() && encloses(o, s.pos[0])) {
            part.iter().for_each(|&f| m.faces[f as usize].v.reverse());
        }
    }
    m.clean();
    Ok(m)
}

/// Parity of crossings along a ray in a direction that rarely hits edges.
fn encloses(m: &Mesh, p: DVec3) -> bool {
    if m.bounds().is_none_or(|(a, b)| p.cmple(a).any() || p.cmpge(b).any()) {
        return false;
    }
    let d = DVec3::new(0.5773, 0.1931, 0.7934);
    let hit = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|i| m.pos[i as usize]);
        let (e, f) = (b - a, c - a);
        let h = d.cross(f);
        let det = e.dot(h);
        let u = (p - a).dot(h) / det;
        let q = (p - a).cross(e);
        let v = d.dot(q) / det;
        det != 0.0 && u >= 0.0 && v >= 0.0 && u + v <= 1.0 && f.dot(q) / det > 0.0
    };
    m.triangles().iter().filter(|(t, _)| hit(t)).count() % 2 == 1
}

/// Flood fill over two-face edges so that neighbours traverse them in opposite directions.
fn orient(m: &mut Mesh) {
    let edges = m.edges();
    let mut done = vec![false; m.faces.len()];
    for start in 0..m.faces.len() {
        if done[start] {
            continue;
        }
        done[start] = true;
        let mut stack = vec![start];
        while let Some(f) = stack.pop() {
            for (a, b) in ring(&m.faces[f].v.clone()) {
                let users = edges.of((a, b));
                if users.len() != 2 {
                    continue;
                }
                for g in users.iter().map(|u| u.face()) {
                    if !done[g] {
                        done[g] = true;
                        if ring(&m.faces[g].v).any(|e| e == (a, b)) {
                            m.faces[g].v.reverse();
                        }
                        stack.push(g);
                    }
                }
            }
        }
    }
}

pub fn triangulate(input: &Mesh) -> Result<Mesh> {
    cap(input.faces.iter().map(|f| f.v.len() - 2).sum::<usize>() as f64)?;
    let mut m = Mesh { pos: input.pos.clone(), ..Default::default() };
    for f in &input.faces {
        for t in input.triangulate(f) {
            m.face(t, &f.attr);
        }
    }
    Ok(m)
}

pub fn tag(node: &str, input: &Mesh, select: &Select, name: &str) -> Result<Mesh> {
    if name.is_empty() || name.contains('*') {
        bail!("name must be non-empty and contain no *");
    }
    let mut m = input.clone();
    let mut tagger = Tagger::default();
    for f in select.faces(input)? {
        let face = &mut m.faces[f as usize];
        face.attr = tagger.add(&face.attr, &format!("{node}.{name}"));
    }
    Ok(m)
}

pub fn paint(input: &Mesh, select: &Select, material: &str) -> Result<Mesh> {
    let mut m = input.clone();
    let mut memo: HashMap<*const Attr, Arc<Attr>> = HashMap::new();
    for f in select.faces(input)? {
        let src = &input.faces[f as usize].attr;
        m.faces[f as usize].attr = memo
            .entry(Arc::as_ptr(src))
            .or_insert_with(|| Arc::new(Attr { material: Some(material.into()), ..(**src).clone() }))
            .clone();
    }
    Ok(m)
}
