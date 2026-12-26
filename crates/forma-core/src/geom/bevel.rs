//! Edge bevel: every beveled vertex is replaced by points on its faces and edges, each beveled
//! edge by a strip, and the hole left at the vertex by a patch.
use super::modify::mitre;
use super::*;
use crate::mesh::{Edge, edge, ring};
use crate::select::Select;
use std::collections::{BTreeSet, HashSet};

#[derive(Clone, Copy)]
struct Corner {
    face: usize,
    prev: u32,
    next: u32,
}

/// Corners around a vertex so that each one's `prev` is the following one's `next`; None if non-manifold.
fn fan(corners: &[Corner]) -> Option<(Vec<Corner>, bool)> {
    let mut by_next = HashMap::new();
    let mut prevs = HashSet::new();
    for c in corners {
        if by_next.insert(c.next, *c).is_some() || !prevs.insert(c.prev) {
            return None;
        }
    }
    let open: Vec<&Corner> = corners.iter().filter(|c| !prevs.contains(&c.next)).collect();
    if open.len() > 1 {
        return None;
    }
    let mut c = **open.first().unwrap_or(&&corners[0]);
    let mut out = vec![c];
    while let Some(&n) = by_next.get(&c.prev) {
        if n.face == out[0].face {
            break;
        }
        c = n;
        out.push(c);
        if out.len() > corners.len() {
            return None;
        }
    }
    (out.len() == corners.len()).then_some((out, open.is_empty()))
}

/// A point that replaces a beveled vertex, at `width * dir` from it.
struct Slot {
    dir: DVec3,
    id: u32,
}

struct Vertex {
    fan: Vec<Corner>,
    closed: bool,
    /// Per corner: points on its `next` side and its `prev` side.
    corner: Vec<(u32, u32)>,
}

pub fn bevel(node: &str, input: &Mesh, select: &Select, width: f64, segments: u32) -> Result<Mesh> {
    positive(width, "width")?;
    let seg = at_least(segments, 1, "segments")?;
    if seg > 64 {
        bail!("segments must be at most 64");
    }
    let edges = input.edges();
    let mut chosen: BTreeSet<Edge> = select
        .edges(input)?
        .into_iter()
        .filter(|e| edges[e].len() == 2)
        .filter(|&(a, b)| {
            // Both faces must traverse the edge in opposite directions.
            let dirs = edges[&(a, b)].iter().filter(|&&f| ring(&input.faces[f as usize].v).any(|x| x == (a, b)));
            dirs.count() == 1
        })
        .collect();
    // Flat edges (boolean triangulation, grid lines) would add nothing but slivers next to real ones.
    let flat = |e: &Edge| input.normal(&input.faces[edges[e][0] as usize]).dot(input.normal(&input.faces[edges[e][1] as usize])) > 0.99999;
    if !chosen.iter().all(flat) {
        chosen.retain(|e| !flat(e));
    }
    let mut corners: Vec<Vec<Corner>> = vec![vec![]; input.pos.len()];
    for (f, face) in input.faces.iter().enumerate() {
        let k = face.v.len();
        for i in 0..k {
            corners[face.v[i] as usize].push(Corner { face: f, prev: face.v[(i + k - 1) % k], next: face.v[(i + 1) % k] });
        }
    }
    let mut fans: BTreeMap<u32, (Vec<Corner>, bool)> = BTreeMap::new();
    let mut bad = vec![];
    for v in chosen.iter().flat_map(|e| [e.0, e.1]).collect::<BTreeSet<_>>() {
        match fan(&corners[v as usize]) {
            Some(f) => {
                fans.insert(v, f);
            }
            None => bad.push(v),
        }
    }
    chosen.retain(|e| !bad.contains(&e.0) && !bad.contains(&e.1));
    if chosen.is_empty() {
        bail!("no edge can be beveled: an edge needs exactly two faces; select other edges or run repair first");
    }
    cap(input.faces.len() as f64 + chosen.len() as f64 * seg as f64 * 2.0 * seg as f64)?;

    let normals: Vec<DVec3> = input.faces.iter().map(|f| input.normal(f)).collect();
    let pos = |v: u32| input.pos[v as usize];
    let mut slots: Vec<Slot> = vec![];
    let mut origin: Vec<u32> = vec![]; // vertex each slot replaces
    let mut verts: BTreeMap<u32, Vertex> = BTreeMap::new();
    for (&v, (f, closed)) in &fans {
        let beveled = |u: u32| chosen.contains(&edge(u, v));
        if !f.iter().any(|c| beveled(c.next) || beveled(c.prev)) {
            continue;
        }
        let dir = |u: u32| (pos(u) - pos(v)).normalize_or_zero();
        // Distance along an unbeveled edge that puts the point `width` away from beveled neighbours.
        let slide = |u: u32| {
            let near: Vec<f64> = f
                .iter()
                .filter_map(|c| {
                    let other = if c.next == u { c.prev } else if c.prev == u { c.next } else { return None };
                    beveled(other).then(|| {
                        let sin = dir(u).cross(dir(other)).length();
                        if sin < 0.1 { 1.0 } else { 1.0 / sin }
                    })
                })
                .collect();
            let d = if near.is_empty() { 1.0 } else { near.iter().sum::<f64>() / near.len() as f64 };
            dir(u) * d
        };
        let mut on_edge: BTreeMap<u32, u32> = BTreeMap::new();
        let add = |d: DVec3, slots: &mut Vec<Slot>, origin: &mut Vec<u32>| {
            slots.push(Slot { dir: d, id: 0 });
            origin.push(v);
            slots.len() as u32 - 1
        };
        let corner = f
            .iter()
            .map(|c| {
                if beveled(c.next) && beveled(c.prev) {
                    let d = mitre(pos(c.prev), pos(v), pos(c.next), normals[c.face]);
                    let o = add(d, &mut slots, &mut origin);
                    (o, o)
                } else {
                    let mut s = |u: u32| *on_edge.entry(u).or_insert_with(|| add(slide(u), &mut slots, &mut origin));
                    if beveled(c.next) {
                        let p = s(c.prev);
                        (p, p)
                    } else if beveled(c.prev) {
                        let p = s(c.next);
                        (p, p)
                    } else {
                        (s(c.next), s(c.prev))
                    }
                }
            })
            .collect();
        verts.insert(v, Vertex { fan: f.clone(), closed: *closed, corner });
    }

    // Clamp: along every face edge the two end offsets together may use at most 98% of it.
    let corner_at = |v: u32, face: usize| {
        let x = verts.get(&v)?;
        let i = x.fan.iter().position(|c| c.face == face)?;
        Some(x.corner[i])
    };
    let mut width = width;
    for (f, face) in input.faces.iter().enumerate() {
        for (a, b) in ring(&face.v) {
            let e = pos(b) - pos(a);
            let len = e.length();
            let along = e / len.max(1e-300);
            let ka = corner_at(a, f).map_or(0.0, |(next, _)| slots[next as usize].dir.dot(along).max(0.0));
            let kb = corner_at(b, f).map_or(0.0, |(_, prev)| (-slots[prev as usize].dir.dot(along)).max(0.0));
            if ka + kb > 1e-9 {
                width = width.min(0.98 * len / (ka + kb));
            }
        }
    }
    if width <= 1e-9 {
        bail!("some edges next to the selection have no length, so nothing fits; run repair first");
    }

    let mut m = Mesh { pos: input.pos.clone(), faces: vec![] };
    for (s, &v) in slots.iter_mut().zip(&origin) {
        s.id = m.vert(pos(v) + s.dir * width);
    }
    let id = |s: u32| slots[s as usize].id;

    // Profiles: arcs between the two points at each end of a beveled edge, shared by point pair.
    let mut ends: BTreeMap<(u32, u32), (u32, Vec<u32>)> = BTreeMap::new(); // pair -> (vertex, edge others)
    for (&v, x) in &verts {
        let k = x.fan.len();
        for i in 0..k {
            let u = x.fan[i].prev;
            if chosen.contains(&edge(u, v)) && (x.closed || i + 1 < k) {
                let (p, q) = (id(x.corner[i].1), id(x.corner[(i + 1) % k].0));
                if p != q {
                    ends.entry((p.min(q), p.max(q))).or_insert((v, vec![])).1.push(u);
                }
            }
        }
    }
    let mut profiles: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
    for (&(p, q), (v, others)) in &ends {
        let (a, b, v_pos) = (m.pos[p as usize], m.pos[q as usize], pos(*v));
        // One strip: control where the tangents meet, on the edge line. A mitre seam: the vertex.
        let control = match others.as_slice() {
            [u] => {
                let e = (pos(*u) - v_pos).normalize_or_zero();
                v_pos + e * ((a - v_pos).dot(e) + (b - v_pos).dot(e)) / 2.0
            }
            _ => v_pos,
        };
        let turn = (control - a).angle_between(b - control);
        let w = if turn.is_finite() { (turn / 2.0).cos().max(0.0) } else { 1.0 };
        let mut list = vec![p];
        for j in 1..seg {
            let t = j as f64 / seg as f64;
            let (x, y, z) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * w, t * t);
            list.push(m.vert((a * x + control * y + b * z) / (x + y + z)));
        }
        list.push(q);
        profiles.insert((p, q), list);
    }
    // All points from p to q, inclusive.
    let arc = |p: u32, q: u32| -> Vec<u32> {
        match profiles.get(&(p.min(q), p.max(q))) {
            // A strip end that collapsed to one point still needs one entry per segment.
            _ if p == q => vec![p; seg + 1],
            Some(l) if l[0] == p => l.clone(),
            Some(l) => l.iter().rev().copied().collect(),
            None => vec![p, q],
        }
    };

    for (f, face) in input.faces.iter().enumerate() {
        let mut r = vec![];
        for &v in &face.v {
            match corner_at(v, f) {
                Some((next, prev)) if next == prev => r.push(id(next)),
                Some((next, prev)) => r.extend(arc(id(prev), id(next))),
                None => r.push(v),
            }
        }
        m.face(r, &face.attr);
    }

    let mut fresh = Fresh::default();
    for &(a, b) in &chosen {
        let (Some(xa), Some(_)) = (verts.get(&a), verts.get(&b)) else { continue };
        // f traverses a->b, g traverses b->a.
        let fi = xa.fan.iter().find(|c| c.next == b).map(|c| c.face);
        let gi = xa.fan.iter().find(|c| c.prev == b).map(|c| c.face);
        let (Some(f), Some(g)) = (fi, gi) else { continue };
        let (Some(fa), Some(fb), Some(ga), Some(gb)) =
            (corner_at(a, f), corner_at(b, f), corner_at(a, g), corner_at(b, g))
        else {
            continue;
        };
        let pa = arc(id(fa.0), id(ga.1));
        let pb = arc(id(fb.1), id(gb.0));
        let attr = fresh.get(node, "bevel", &input.faces[f].attr);
        for j in 0..pa.len().min(pb.len()) - 1 {
            m.face([pa[j], pa[j + 1], pb[j + 1], pb[j]], &attr);
        }
    }

    for (&v, x) in &verts {
        let k = x.fan.len();
        let mut points = BTreeSet::new();
        let mut outline: Vec<u32> = vec![];
        for i in 0..k {
            let (next, prev) = (id(x.corner[i].0), id(x.corner[i].1));
            let after = if x.closed || i + 1 < k { id(x.corner[(i + 1) % k].0) } else { id(x.corner[0].0) };
            points.extend([next, prev]);
            for (p, q) in [(next, prev), (prev, after)] {
                if p != q {
                    let a = arc(p, q);
                    outline.extend(&a[..a.len() - 1]);
                }
            }
        }
        if points.len() < 3 {
            continue;
        }
        let attr = fresh.get(node, "bevel", &input.faces[x.fan[0].face].attr);
        // Only true corners are domed; where one or two bevels pass, the hole is flat and rings would fold.
        let strips = (0..k).filter(|&i| chosen.contains(&edge(x.fan[i].next, v))).count();
        let strips = strips + usize::from(!x.closed && chosen.contains(&edge(x.fan[k - 1].prev, v)));
        let irregular = strips < x.fan.len() && {
            let pts: Vec<DVec3> = outline.iter().map(|&i| m.pos[i as usize]).collect();
            sphere_fit(&pts).is_none()
        };
        if seg == 1 || strips < 3 || irregular {
            m.face(outline, &attr);
        } else {
            patch(&mut m, outline, pos(v), seg, &attr);
        }
    }
    m.clean();
    Ok(m)
}

/// Least-squares sphere through the points, if they lie on one closely.
fn sphere_fit(p: &[DVec3]) -> Option<(DVec3, f64)> {
    let mean = p.iter().sum::<DVec3>() / p.len() as f64;
    let scale = p.iter().map(|p| p.distance(mean)).fold(0.0, f64::max);
    if scale <= 0.0 {
        return None;
    }
    let mut ata = glam::DMat4::ZERO;
    let mut atb = glam::DVec4::ZERO;
    for &q in p {
        let q = (q - mean) / scale;
        let row = (2.0 * q).extend(1.0);
        ata += glam::DMat4::from_cols(row * row.x, row * row.y, row * row.z, row * row.w);
        atb += row * q.length_squared();
    }
    if ata.determinant().abs() < 1e-9 * (p.len() as f64).powi(4) {
        return None;
    }
    let s = ata.inverse() * atb;
    let c = s.truncate();
    let r = (s.w + c.length_squared()).sqrt();
    let good = r.is_finite() && p.iter().all(|&q| (((q - mean) / scale).distance(c) - r).abs() < 0.01 * r);
    good.then_some((mean + c * scale, r * scale))
}

/// Concentric quad rings shrinking to a small n-gon.
fn patch(m: &mut Mesh, outline: Vec<u32>, v: DVec3, seg: usize, attr: &Arc<Attr>) {
    let pts: Vec<DVec3> = outline.iter().map(|&i| m.pos[i as usize]).collect();
    let mid = pts.iter().sum::<DVec3>() / pts.len() as f64;
    let sphere = sphere_fit(&pts);
    let rings = seg.div_ceil(2);
    let mut last = outline;
    for k in 1..=rings {
        let t = k as f64 / (rings + 1) as f64;
        let ring: Vec<u32> = pts
            .iter()
            .map(|&p| {
                let q = p.lerp(mid, t);
                m.vert(match sphere {
                    Some((c, r)) => c + (q - c).normalize_or_zero() * r,
                    None => q + (v - mid) * 0.5 * (2.0 * t - t * t),
                })
            })
            .collect();
        for i in 0..ring.len() {
            let j = (i + 1) % ring.len();
            m.face([last[i], last[j], ring[j], ring[i]], attr);
        }
        last = ring;
    }
    m.face(last, attr);
}
