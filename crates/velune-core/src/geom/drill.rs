//! Holes and pegs: tools that pass through flat faces without touching an edge of the solid. The outline of a tool on
//! a face is then a ring of points where its edges pass through, and nothing else changes. `None` means that it is
//! not that simple, or too close to call; the general boolean decides then.
use super::*;
use crate::mesh::{Face, Lists, Ring, each, edge, plane_axes, ring, triangulate_2d};
use smallvec::SmallVec;

/// The plane of a face and its outline there.
struct Flat {
    o: DVec3,
    n: DVec3,
    x: DVec3,
    y: DVec3,
    ring: Vec<DVec2>,
    lo: DVec3,
    hi: DVec3,
}

impl Flat {
    fn new(m: &Mesh, f: &Face, eps: f64) -> Option<Flat> {
        let (o, n) = (m.center(f), m.normal(f));
        let (x, y) = plane_axes(n);
        let points = || f.v.iter().map(|&v| m.pos[v as usize]);
        let (lo, hi) = points().fold((DVec3::MAX, DVec3::MIN), |(a, b), p| (a.min(p), b.max(p)));
        let mut flat = Flat { o, n, x, y, ring: vec![], lo: lo - eps, hi: hi + eps };
        flat.ring = points().map(|p| flat.at(p)).collect();
        (n != DVec3::ZERO && points().all(|p| (p - o).dot(n).abs() <= eps)).then_some(flat)
    }

    fn at(&self, p: DVec3) -> DVec2 {
        DVec2::new((p - self.o).dot(self.x), (p - self.o).dot(self.y))
    }

    /// Where a line from `p` to `q` passes through the face, if it does. `None` if it is too close to call.
    #[allow(clippy::option_option)]
    fn cross(&self, (p, dp): (DVec3, f64), (q, dq): (DVec3, f64), eps: f64) -> Option<Option<(f64, DVec3)>> {
        if dp.min(dq) > eps || dp.max(dq) < -eps || p.min(q).cmpgt(self.hi).any() || p.max(q).cmplt(self.lo).any() {
            return Some(None);
        }
        if dp.abs() <= eps || dq.abs() <= eps {
            // An end on the plane matters only next to the face.
            let away = |p: DVec3| p.cmpgt(self.hi).any() || p.cmplt(self.lo).any();
            return match (dp.abs() <= eps, dq.abs() <= eps) {
                (true, false) if away(p) => Some(None),
                (false, true) if away(q) => Some(None),
                _ => None,
            };
        }
        let t = dp / (dp - dq);
        let hit = p.lerp(q, t);
        let c = self.at(hit);
        let mut inside = false;
        for i in 0..self.ring.len() {
            let (a, b) = (self.ring[i], self.ring[(i + 1) % self.ring.len()]);
            let along = ((c - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
            if c.distance_squared(a + (b - a) * along) <= eps * eps {
                return None;
            }
            inside ^= (a.y > c.y) != (b.y > c.y) && c.x < (b.x - a.x) * (c.y - a.y) / (b.y - a.y) + a.x;
        }
        Some(inside.then_some((t, hit)))
    }
}

/// An edge of a tool passing through a face of the solid.
#[derive(Clone, Copy)]
struct Hit {
    t: f64,
    face: u32,
    /// Vertex of the result.
    vert: u32,
    /// Going from the smaller to the larger vertex of the edge leads into the solid.
    enters: bool,
}

/// `inputs[0]` without the other inputs, or united with them. They are clean and keep clear of each other.
/// `attrs` are what the faces of all inputs, one after the other, carry in the result.
pub fn drill(inputs: &[Arc<Mesh>], attrs: &[Arc<Attr>], cut: bool) -> Option<Mesh> {
    let a = &inputs[0];
    // shortcut: every face meets every edge; a tree would pay off beyond this.
    if a.faces.len() * inputs[1..].iter().map(|m| m.faces.len()).sum::<usize>() > 1_000_000 {
        return None;
    }
    let mut t = Mesh::default();
    inputs[1..].iter().for_each(|m| t.append(m));
    let (edges, sides) = (t.edges(), a.edges());
    let (lo, hi) = a.bounds()?;
    let eps = (hi - lo).length() * 1e-9;
    let flats: Vec<Flat> = a.faces.iter().map(|f| Flat::new(a, f, eps)).collect::<Option<_>>()?;

    let whole = |f: &Face| {
        let flat = Flat::new(&t, f, eps)?;
        let end = |v: u32| (a.pos[v as usize], (a.pos[v as usize] - flat.o).dot(flat.n));
        sides.list.iter().all(|&(u, v)| matches!(flat.cross(end(u), end(v), eps), Some(None))).then_some(())
    };
    let touched = |f: &&Face| {
        let (x, y) = f.v.iter().map(|&v| t.pos[v as usize]).fold((DVec3::MAX, DVec3::MIN), |(a, b), p| (a.min(p), b.max(p)));
        x.cmple(hi + eps).all() && y.cmpge(lo - eps).all()
    };
    let near: Vec<&Face> = t.faces.iter().filter(touched).collect();
    each(near.len(), near.len() * 4, |i| whole(near[i])).into_iter().collect::<Option<()>>()?;

    let base = (a.pos.len() + t.pos.len()) as u32;
    let mut m = Mesh { pos: [&a.pos[..], &t.pos[..]].concat(), ..Default::default() };
    let mut hits: Vec<SmallVec<[Hit; 2]>> = vec![SmallVec::new(); edges.len()];
    for (face, flat) in flats.iter().enumerate() {
        let far: Vec<f64> = t.pos.iter().map(|&p| (p - flat.o).dot(flat.n)).collect();
        for (i, &(u, v)) in edges.list.iter().enumerate() {
            let end = |v: u32| (t.pos[v as usize], far[v as usize]);
            if let Some((t, p)) = flat.cross(end(u), end(v), eps)? {
                hits[i].push(Hit { t, face: face as u32, vert: m.vert(p), enters: far[u as usize] > 0.0 });
            }
        }
    }
    if m.pos.len() == base as usize {
        return None;
    }

    // Which vertices of the tools are inside of the solid.
    let mut inside: Vec<Option<bool>> = vec![None; t.pos.len()];
    let mut work = vec![];
    for (i, list) in hits.iter_mut().enumerate().filter(|(_, l)| !l.is_empty()) {
        list.sort_by(|a, b| a.t.total_cmp(&b.t));
        let (u, v) = edges.list[i];
        let mut now = !list[0].enters;
        for (v, at_start) in [(u, true), (v, false)] {
            if !at_start {
                for h in list.iter() {
                    if h.enters == now {
                        return None;
                    }
                    now = h.enters;
                }
            }
            if inside[v as usize].replace(now).is_some_and(|x| x != now) {
                return None;
            }
            work.push(v);
        }
        if list.windows(2).any(|w| m.pos[w[0].vert as usize].distance(m.pos[w[1].vert as usize]) <= eps) {
            return None;
        }
    }
    let free = || edges.list.iter().zip(&hits).filter(|(_, h)| h.is_empty()).map(|(e, _)| *e);
    let near = Lists::new(t.pos.len(), free().chain(free().map(|(u, v)| (v, u))));
    let spread = |mut work: Vec<u32>, inside: &mut Vec<Option<bool>>| -> Option<(DVec3, DVec3)> {
        let (mut x, mut y) = (DVec3::MAX, DVec3::MIN);
        while let Some(v) = work.pop() {
            (x, y) = (x.min(t.pos[v as usize]), y.max(t.pos[v as usize]));
            for &w in near.of(v as usize) {
                match inside[w as usize] {
                    None => {
                        inside[w as usize] = inside[v as usize];
                        work.push(w);
                    }
                    known if known != inside[v as usize] => return None,
                    _ => {}
                }
            }
        }
        Some((x, y))
    };
    spread(work, &mut inside)?;
    for v in 0..t.pos.len() {
        if inside[v].is_none() {
            // A part that passes through nothing: fine if it is clearly elsewhere.
            inside[v] = Some(false);
            let (x, y) = spread(vec![v as u32], &mut inside)?;
            if x.cmple(hi + eps).all() && y.cmpge(lo - eps).all() {
                return None;
            }
        }
    }

    // The faces of the tools: whole, dropped, or the parts of them on the right side.
    let mut rims: Vec<FxMap<u32, u32>> = vec![FxMap::default(); a.faces.len()];
    let mut made = vec![];
    let mut add = |mut v: Ring, f: usize| {
        if cut {
            v.reverse();
        }
        made.push(Face { v, attr: attrs[a.faces.len() + f].clone() });
    };
    for (f, face) in t.faces.iter().enumerate() {
        // Corners, and the points where the outline passes through a face of the solid.
        let mut walk: SmallVec<[(u32, Option<(u32, bool)>); 8]> = SmallVec::new();
        for (u, v) in ring(&face.v) {
            walk.push((a.pos.len() as u32 + u, None));
            let list = &hits[edges.index(edge(u, v))?];
            let step = |h: &Hit| (h.vert, Some((h.face, h.enters == (u < v))));
            if u < v { walk.extend(list.iter().map(step)) } else { walk.extend(list.iter().rev().map(step)) }
        }
        if walk.len() == face.v.len() {
            if inside[face.v[0] as usize] == Some(cut) {
                add(walk.iter().map(|w| w.0).collect(), f);
            }
            continue;
        }
        let mut used: SmallVec<[bool; 8]> = SmallVec::from_elem(false, walk.len());
        for start in 0..walk.len() {
            if used[start] || walk[start].1.is_none_or(|(_, enters)| enters != cut) {
                continue;
            }
            let mut part = Ring::new();
            let mut i = start;
            loop {
                if std::mem::replace(&mut used[i], true) {
                    return None;
                }
                part.push(walk[i].0);
                i = (i + 1) % walk.len();
                if let Some((face, _)) = walk[i].1 {
                    // The way back in is the other point on the same face.
                    part.push(walk[i].0);
                    let mut other = (0..walk.len()).filter(|&k| k != i && walk[k].1.is_some_and(|w| w.0 == face));
                    let (back, None) = (other.next()?, other.next()) else { return None };
                    let (from, to) = if cut { (walk[i].0, walk[back].0) } else { (walk[back].0, walk[i].0) };
                    if rims[face as usize].insert(from, to).is_some() {
                        return None;
                    }
                    i = back;
                    if i == start {
                        break;
                    }
                }
            }
            add(part, f);
        }
    }

    // The faces of the solid, with the rims as holes.
    let holes = |(f, rim): (usize, &FxMap<u32, u32>)| -> Option<Vec<Face>> {
        let (face, flat) = (&a.faces[f], &flats[f]);
        if rim.is_empty() {
            return Some(vec![Face { v: face.v.clone(), attr: attrs[f].clone() }]);
        }
        let mut all = face.v.to_vec();
        let mut points = flat.ring.clone();
        let mut starts = vec![];
        let mut keys: Vec<u32> = rim.keys().copied().collect();
        keys.sort_unstable();
        let mut seen = vec![false; m.pos.len() - base as usize];
        for first in keys {
            if seen[(first - base) as usize] {
                continue;
            }
            let from = all.len();
            let mut v = first;
            while !std::mem::replace(&mut seen[(v - base) as usize], true) {
                all.push(v);
                points.push(flat.at(m.pos[v as usize]));
                v = *rim.get(&v)?;
            }
            // The other way round it would be an island.
            if v != first || signed_area(&points[from..]) >= 0.0 {
                return None;
            }
            starts.push(from as u32);
        }
        Some(fill(&points, &starts)?.into_iter().map(|t| Face { v: Ring::from_slice(&t.map(|i| all[i as usize])), attr: attrs[f].clone() }).collect())
    };
    let kept: Vec<Vec<Face>> = each(rims.len(), m.pos.len() * 4, |f| holes((f, &rims[f]))).into_iter().collect::<Option<_>>()?;
    m.faces = kept.into_iter().flatten().chain(made).collect();
    m.clean();
    m.is_closed().then_some(m)
}

/// Triangles between a ring and the holes that begin at `starts`, if every point is used and the area is right.
pub fn fill(points: &[DVec2], starts: &[u32]) -> Option<Vec<[u32; 3]>> {
    let ends = starts.iter().map(|&s| s as usize).chain([points.len()]);
    let area: f64 = std::iter::once(0).chain(starts.iter().map(|&s| s as usize)).zip(ends).map(|(a, b)| signed_area(&points[a..b])).sum();
    let turn = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|i| points[i as usize]);
        (b - a).perp_dot(c - a) / 2.0
    };
    let new = triangulate_2d(points, starts);
    let whole = (new.iter().map(|t| turn(t).abs()).sum::<f64>() - area).abs() < 1e-9 * area && new.len() == points.len() + 2 * starts.len() - 2;
    whole.then(|| new.into_iter().map(|t| if turn(&t) < 0.0 { [t[0], t[2], t[1]] } else { t }).collect())
}
