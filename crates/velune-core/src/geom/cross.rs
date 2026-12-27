//! Two solids whose surfaces pass through each other. Only faces near the line where they meet are worked on; the
//! rest is kept or dropped whole. Which edge passes through which triangle is decided with whole numbers, as if the
//! second solid were moved by next to nothing, so the answers always fit together. `None` leaves it to the library:
//! faces that lie on each other, or slivers.
use super::*;
use crate::mesh::{Edge, Edges, Face, Lists, Ring, each, edge, plane_axes, ring};
use crate::op::BoolMode;
use smallvec::SmallVec;

/// Finest step in relation to the size of both solids; the products below then fit into 128 bits.
const STEPS: f64 = (1u64 << 40) as f64;
/// What counts as the same place, in relation to the size.
const EPS: f64 = 1e-9;

type Whole = [i64; 3];
type Wide = [i128; 3];

fn sub(a: Whole, b: Whole) -> Whole {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: Whole, b: Whole) -> Wide {
    let m = |i: usize, j: usize| i128::from(a[i]) * i128::from(b[j]) - i128::from(a[j]) * i128::from(b[i]);
    [m(1, 2), m(2, 0), m(0, 1)]
}

fn dot(a: Wide, b: Whole) -> i128 {
    a[0] * i128::from(b[0]) + a[1] * i128::from(b[1]) + a[2] * i128::from(b[2])
}

/// Whether `d` is positive. Zero is decided by how it changes when the second solid moves: `by`, or against it.
fn positive(d: i128, by: Wide, along: bool) -> Option<bool> {
    if d != 0 { Some(d > 0) } else { by.iter().find(|&&x| x != 0).map(|&x| (x > 0) == along) }
}

/// The part of space both solids reach, in cells.
struct Grid {
    lo: DVec3,
    per: DVec3,
    n: [usize; 3],
}

type Cells = ([usize; 3], [usize; 3]);

impl Grid {
    /// The cells a box touches.
    fn cells(&self, (lo, hi): (DVec3, DVec3)) -> Option<Cells> {
        let (a, b) = (((lo - self.lo) * self.per).to_array(), ((hi - self.lo) * self.per).to_array());
        let out = (0..3).any(|k| b[k] < 0.0 || a[k] > self.n[k] as f64);
        (!out).then(|| (std::array::from_fn(|k| (a[k].max(0.0) as usize).min(self.n[k] - 1)), std::array::from_fn(|k| (b[k] as usize).min(self.n[k] - 1))))
    }

    fn each(&self, (a, b): Cells) -> impl Iterator<Item = usize> + Clone + use<> {
        let n = self.n;
        (a[2]..=b[2]).flat_map(move |z| (a[1]..=b[1]).flat_map(move |y| (a[0]..=b[0]).map(move |x| (z * n[1] + y) * n[0] + x)))
    }
}

struct Tri {
    id: [u32; 3],
    p: [Whole; 3],
    n: Wide,
    cells: Cells,
    face: u32,
    /// The first of the triangles that are cut as one: those of a flat face.
    unit: u32,
    flat: bool,
}

/// An edge passing through a triangle of the other solid.
#[derive(Clone, Copy)]
struct Pierce {
    /// Which solid the edge belongs to.
    of: usize,
    edge: Edge,
    tri: u32,
    /// How far along the edge, from its smaller vertex.
    t: f64,
    /// Whether that way leads into the other solid.
    enters: bool,
}

/// Where the line from `u` to `v` passes through a triangle whose plane has them on different sides.
fn pierces(t: &Tri, first: bool, u: Whole, v: Whole) -> Option<bool> {
    let along = sub(v, u);
    let side = |k: usize| {
        let c = cross(along, sub(t.p[(k + 1) % 3], t.p[k]));
        positive(dot(c, sub(t.p[k], u)), c, !first)
    };
    let (a, b, c) = (side(0)?, side(1)?, side(2)?);
    Some(a == b && b == c)
}

/// The line in which two triangles meet: where it starts and ends, along `normal of s × normal of t`.
#[allow(clippy::option_option)]
fn meet((i, s): (u32, &Tri), (j, t): (u32, &Tri)) -> Option<Option<[Pierce; 2]>> {
    let far = |t: &Tri, s: &Tri| s.p.map(|p| dot(t.n, sub(p, t.p[0])));
    let up = |t: &Tri, d: [i128; 3], first: bool| -> Option<[bool; 3]> {
        Some([positive(d[0], t.n, first)?, positive(d[1], t.n, first)?, positive(d[2], t.n, first)?])
    };
    let (ds, dt) = (far(t, s), far(s, t));
    // Faces on each other: only the library knows how to merge them.
    let near = |d: [i128; 3], n: Wide| {
        let most = d.iter().map(|d| d.unsigned_abs()).max().unwrap_or(0) as f64;
        most <= EPS * STEPS * n.iter().map(|&x| (x as f64).powi(2)).sum::<f64>().sqrt()
    };
    if near(ds, t.n) || near(dt, s.n) {
        return None;
    }
    let (us, ut) = (up(t, ds, false)?, up(s, dt, true)?);
    if us == [us[0]; 3] || ut == [ut[0]; 3] {
        return Some(None);
    }
    let mut ends = [None, None];
    for (of, a, b, tri, d, up) in [(0, s, t, j, ds, us), (1, t, s, i, dt, ut)] {
        for k in 0..3 {
            let l = (k + 1) % 3;
            if up[k] != up[l] && pierces(b, of == 1, a.p[k], a.p[l])? {
                let (x, y) = (d[k].unsigned_abs() as f64, d[l].unsigned_abs() as f64);
                let enters = up[k];
                let forward = a.id[k] < a.id[l];
                let hit = Pierce { of, edge: edge(a.id[k], a.id[l]), tri, t: if forward { x } else { y } / (x + y), enters: enters == forward };
                if ends[usize::from(enters == (of == 0))].replace(hit).is_some() {
                    return None;
                }
            }
        }
    }
    match ends {
        [None, None] => Some(None),
        [Some(a), Some(b)] => Some(Some([a, b])),
        _ => None,
    }
}

/// Points on the edges of one solid, in order: place, number, whether the way leads into the other solid.
type Marks = FxMap<Edge, SmallVec<[(f64, u32, bool); 2]>>;

struct Side<'a> {
    m: &'a Mesh,
    tris: Vec<Tri>,
    /// Faces with a line on them.
    cut: Vec<bool>,
    marks: Marks,
}

/// Which vertices are inside of the other solid.
fn inside(s: &Side, other: &Mesh, first: bool, whole: impl Fn(DVec3) -> Whole) -> Option<Vec<bool>> {
    let mut up: Vec<u32> = (0..s.m.pos.len() as u32).collect();
    fn root(up: &mut [u32], mut v: u32) -> u32 {
        while up[v as usize] != v {
            up[v as usize] = up[up[v as usize] as usize];
            v = up[v as usize];
        }
        v
    }
    for (f, &cut) in s.m.faces.iter().zip(&s.cut) {
        for (u, v) in ring(&f.v) {
            if !cut || !s.marks.contains_key(&edge(u, v)) {
                let (a, b) = (root(&mut up, u), root(&mut up, v));
                up[a.max(b) as usize] = a.min(b);
            }
        }
    }
    let mut known: Vec<Option<bool>> = vec![None; up.len()];
    for (&(u, v), marks) in &s.marks {
        if marks.windows(2).any(|w| w[0].2 == w[1].2) {
            return None;
        }
        for (v, now) in [(u, !marks[0].2), (v, marks[marks.len() - 1].2)] {
            if known[root(&mut up, v) as usize].replace(now).is_some_and(|x| x != now) {
                return None;
            }
        }
    }
    // Parts that meet nothing: count what lies between them and a point far away.
    let (lo, hi) = other.bounds()?;
    let mut tris = vec![];
    let mut casts = 0;
    for v in 0..up.len() {
        if up[v] as usize != v || known[v].is_some() {
            continue;
        }
        let p = s.m.pos[v];
        known[v] = Some(false);
        if p.cmpge(lo).all() && p.cmple(hi).all() {
            if tris.is_empty() {
                tris = other.triangles().into_iter().map(|(id, _)| tri(other, id, 0, &whole)).collect();
            }
            casts += tris.len();
            if casts > 4_000_000 {
                return None;
            }
            let p = whole(p);
            let away = [1 << 41, p[1] + (1 << 39) + 7919, p[2] + (1 << 38) + 104_729];
            let hit = |t: &Tri| -> Option<bool> {
                let at = |p| positive(dot(t.n, sub(p, t.p[0])), t.n, !first);
                Some(at(p)? != at(away)? && pierces(t, !first, p, away)?)
            };
            for t in &tris {
                known[v] = Some(known[v]? != hit(t)?);
            }
        }
    }
    (0..up.len() as u32).map(|v| known[root(&mut up, v) as usize]).collect()
}

fn tri(m: &Mesh, id: [u32; 3], face: u32, whole: impl Fn(DVec3) -> Whole) -> Tri {
    let p = id.map(|v| whole(m.pos[v as usize]));
    Tri { id, p, n: cross(sub(p[1], p[0]), sub(p[2], p[0])), cells: ([1; 3], [0; 3]), face, unit: 0, flat: true }
}

/// Two clean solids as one. `attrs` are what the faces of the first and then the second carry in the result.
pub fn combine(a: &Mesh, b: &Mesh, attrs: &[Arc<Attr>], mode: BoolMode) -> Option<Mesh> {
    let solids = [a, b];
    let ((al, ah), (bl, bh)) = (a.bounds()?, b.bounds()?);
    let (lo, hi) = (al.min(bl), ah.max(bh));
    let size = (hi - lo).max_element();
    let eps = size * EPS;
    let whole = |p: DVec3| ((p - lo) / size * STEPS).round().as_i64vec3().to_array();

    // Cells of the common space, about as many as faces.
    let (from, to) = (al.max(bl) - 2.0 * eps, ah.min(bh) + 2.0 * eps);
    if from.cmpgt(to).any() {
        return None;
    }
    let room = to - from;
    let boxes = |m: &Mesh, i: usize| {
        let (x, y) = m.faces[i].v.iter().map(|&v| m.pos[v as usize]).fold((DVec3::MAX, DVec3::MIN), |(a, b), p| (a.min(p), b.max(p)));
        (x - eps, y + eps)
    };
    let mut count = ((a.faces.len() + b.faces.len()) as f64).clamp(64.0, 65_536.0);
    let (grid, [ca, cb]) = loop {
        let cell = (room.element_product() / count).cbrt().max(room.max_element() / 256.0);
        let n = (room / cell).ceil().max(DVec3::ONE);
        let grid = Grid { lo: from, per: n / room, n: n.to_array().map(|n| n as usize) };
        let cells = solids.map(|m| each(m.faces.len(), m.faces.len(), |i| grid.cells(boxes(m, i))));
        let load: usize = cells.iter().flatten().flatten().map(|(a, b)| (0..3).map(|k| b[k] - a[k] + 1).product::<usize>()).sum();
        // Long faces across many cells: coarser cells then.
        if load < 4_000_000 || count <= 64.0 {
            break (grid, cells);
        }
        count = (count / 8.0).max(64.0);
    };
    let total = grid.n.iter().product::<usize>();
    let near = |list: &[Option<Cells>], other: &[bool]| -> Vec<u32> {
        let on = each(list.len(), list.len(), |i| list[i].is_some_and(|c| grid.each(c).any(|c| other[c])));
        (0..list.len() as u32).filter(|&i| on[i as usize]).collect()
    };
    let mark = |cells: &mut dyn Iterator<Item = Cells>| {
        let mut on = vec![false; total];
        cells.for_each(|c| grid.each(c).for_each(|c| on[c] = true));
        on
    };
    let nb = near(&cb, &mark(&mut ca.iter().flatten().copied()));
    let na = near(&ca, &mark(&mut nb.iter().filter_map(|&i| cb[i as usize])));

    let flat = |m: &Mesh, f: &Face| {
        let (o, n) = (m.center(f), m.normal(f));
        f.v.iter().all(|&v| (m.pos[v as usize] - o).dot(n).abs() <= eps)
    };
    let side = |list: Vec<u32>, of: usize| {
        let m = solids[of];
        let mut tris: Vec<Tri> = vec![];
        for f in list {
            let face = &m.faces[f as usize];
            let (parts, first) = (m.triangulate(face), tris.len());
            let one = parts.len() == 1 || flat(m, face);
            for id in parts {
                let mut t = tri(m, id, f, whole);
                t.unit = if one { first } else { tris.len() } as u32;
                let p = id.map(|v| m.pos[v as usize]);
                t.cells = grid.cells((p[0].min(p[1]).min(p[2]) - eps, p[0].max(p[1]).max(p[2]) + eps)).unwrap_or(t.cells);
                t.flat = one;
                tris.push(t);
            }
        }
        Side { m, tris, cut: vec![false; m.faces.len()], marks: Marks::default() }
    };
    let (sa, sb) = rayon::join(|| side(na, 0), || side(nb, 1));
    let mut sides = [sa, sb];

    // Every pair of triangles that meets.
    let [ta, tb] = [&sides[0].tris, &sides[1].tris];
    let cells = Lists::new(total, tb.iter().enumerate().flat_map(|(i, t)| grid.each(t.cells).map(move |c| (c as u32, i as u32))));
    let lines = each(ta.len(), ta.len() * 16, |i| {
        let s = &ta[i];
        let mut out: SmallVec<[(u32, u32, [Pierce; 2]); 4]> = SmallVec::new();
        for c in grid.each(s.cells) {
            for &j in cells.of(c) {
                let t = &tb[j as usize];
                let ((a, b), (x, y)) = (s.cells, t.cells);
                // A pair in many cells belongs to the first of them.
                let corner: [usize; 3] = std::array::from_fn(|k| a[k].max(x[k]));
                if (0..3).any(|k| b[k].min(y[k]) < corner[k]) || c != (corner[2] * grid.n[1] + corner[1]) * grid.n[0] + corner[0]
                    || (0..3).any(|k| {
                        let (p, q) = (s.p.map(|p| p[k]), t.p.map(|p| p[k]));
                        let gap = (4.0 * EPS * STEPS) as i64;
                        p.iter().max() < q.iter().min().map(|x| x - gap).as_ref() || q.iter().max() < p.iter().min().map(|x| x - gap).as_ref()
                    })
                {
                    continue;
                }
                if let Some(ends) = meet((i as u32, s), (j, t))? {
                    out.push((i as u32, j, ends));
                }
            }
        }
        Some(out)
    });

    // The points, and the lines on each face: solid, unit, from, to.
    let base = (a.pos.len() + b.pos.len()) as u32;
    let mut pos = vec![];
    // Points inside a flat face, where only its triangles meet.
    let mut seam = vec![];
    let mut numbers: FxMap<(usize, Edge, u32), u32> = FxMap::default();
    let mut on: Vec<(usize, u32, u32, u32)> = vec![];
    for line in lines {
        for (i, j, ends) in line? {
            let [start, end] = ends.map(|p| {
                let m = solids[p.of];
                *numbers.entry((p.of, p.edge, p.tri)).or_insert_with(|| {
                    let n = base + pos.len() as u32;
                    pos.push(m.pos[p.edge.0 as usize].lerp(m.pos[p.edge.1 as usize], p.t));
                    let t = &sides[p.of].tris[if p.of == 0 { i } else { j } as usize];
                    seam.push(t.flat && !ring(&m.faces[t.face as usize].v).any(|(u, v)| edge(u, v) == p.edge));
                    sides[p.of].marks.entry(p.edge).or_default().push((p.t, n, p.enters));
                    n
                })
            });
            let (s, t) = (&sides[0].tris[i as usize], &sides[1].tris[j as usize]);
            let (us, ut, fs, ft) = (s.unit, t.unit, s.face, t.face);
            on.push(if mode == BoolMode::Intersection { (0, us, start, end) } else { (0, us, end, start) });
            on.push(if mode == BoolMode::Union { (1, ut, start, end) } else { (1, ut, end, start) });
            sides[0].cut[fs as usize] = true;
            sides[1].cut[ft as usize] = true;
        }
    }
    for s in &mut sides {
        s.marks.values_mut().for_each(|l| l.sort_by(|a, b| a.0.total_cmp(&b.0)));
    }
    let [sa, sb] = &sides;
    let (ia, ib) = rayon::join(|| inside(sa, b, true, whole), || inside(sb, a, false, whole));
    let within = [ia?, ib?];
    let keep = [mode == BoolMode::Intersection, mode != BoolMode::Union];
    let offset = [0, a.pos.len() as u32];

    // What is left of the faces with lines on them.
    let spot = |v: u32| if v >= base { pos[(v - base) as usize] } else if v >= offset[1] { b.pos[(v - offset[1]) as usize] } else { a.pos[v as usize] };
    let rest = |of: usize, unit: u32, lines: &[(usize, u32, u32, u32)]| -> Option<Vec<Ring>> {
        let s = &sides[of];
        let t = &s.tris[unit as usize];
        let face = &s.m.faces[t.face as usize];
        let outline = if t.flat { &face.v[..] } else { &t.id[..] };
        let mut steps: Vec<(u32, u32)> = lines.iter().map(|l| (l.2, l.3)).collect();
        for (u, v) in ring(outline) {
            let (mut last, mut now) = (u + offset[of], within[of][u as usize]);
            let mut step = |to: u32, now: bool| {
                if now == keep[of] {
                    steps.push((last, to));
                }
                last = to;
            };
            if let Some(marks) = s.marks.get(&edge(u, v)) {
                let mut pass = |n: u32| {
                    step(n, now);
                    now = !now;
                };
                if u < v { marks.iter().for_each(|m| pass(m.1)) } else { marks.iter().rev().for_each(|m| pass(m.1)) }
            }
            step(v + offset[of], now);
        }
        // Follow the steps into rings.
        steps.sort_unstable();
        if steps.windows(2).any(|w| w[0].0 == w[1].0) {
            return None;
        }
        let mut used = vec![false; steps.len()];
        let mut rings: Vec<Ring> = vec![];
        for start in 0..steps.len() {
            let (mut r, mut i) = (Ring::new(), start);
            while !std::mem::replace(&mut used[i], true) {
                if steps[i].0 < base || !seam[(steps[i].0 - base) as usize] {
                    r.push(steps[i].0);
                }
                i = steps.binary_search_by_key(&steps[i].1, |s| s.0).ok()?;
            }
            if i != start {
                return None;
            }
            if r.len() > 2 {
                rings.push(r);
            }
        }
        if rings.len() < 2 {
            return Some(rings);
        }
        // Rings the other way round are holes of the ring around them.
        let (o, (x, y)) = (s.m.center(face), plane_axes(s.m.normal(face)));
        let flat: Vec<Vec<DVec2>> = rings.iter().map(|r| r.iter().map(|&v| spot(v) - o).map(|p| DVec2::new(p.dot(x), p.dot(y))).collect()).collect();
        let (outer, holes): (Vec<usize>, Vec<usize>) = (0..rings.len()).partition(|&i| signed_area(&flat[i]) > 0.0);
        let mut out = vec![];
        let mut placed = 0;
        for i in outer {
            let own: Vec<usize> = holes.iter().copied().filter(|&h| contains(&flat[i], flat[h][0])).collect();
            if own.is_empty() {
                out.push(rings[i].clone());
                continue;
            }
            placed += own.len();
            let (mut all, mut points, mut starts) = (rings[i].to_vec(), flat[i].clone(), vec![]);
            for h in own {
                starts.push(all.len() as u32);
                all.extend(&rings[h]);
                points.extend(&flat[h]);
            }
            out.extend(drill::fill(&points, &starts)?.into_iter().map(|t| Ring::from_slice(&t.map(|i| all[i as usize]))));
        }
        (placed == holes.len()).then_some(out)
    };
    on.sort_by_key(|l| (l.0, l.1));
    // A bent face is cut triangle by triangle; those without a line belong to it all the same.
    let mut groups = vec![];
    let mut from = 0;
    for (of, s) in sides.iter().enumerate() {
        for i in (0..s.tris.len()).filter(|&i| s.tris[i].unit == i as u32 && s.cut[s.tris[i].face as usize]) {
            let n = on[from..].iter().take_while(|l| (l.0, l.1) == (of, i as u32)).count();
            groups.push((of, i as u32, &on[from..from + n]));
            from += n;
        }
    }
    let mut parts: Vec<Vec<Ring>> = each(groups.len(), on.len() * 8, |i| rest(groups[i].0, groups[i].1, groups[i].2)).into_iter().collect::<Option<_>>()?;

    // Points in the same place become one.
    let mut same: Vec<u32> = (base..base + pos.len() as u32).collect();
    let find = |same: &[u32], mut v: u32| {
        while v >= base && same[(v - base) as usize] != v {
            v = same[(v - base) as usize];
        }
        v
    };
    let mut welded = false;
    for (u, v) in parts.iter().flatten().flat_map(|r| ring(r)) {
        if u.max(v) >= base && spot(u).distance_squared(spot(v)) <= eps * eps {
            let (u, v) = (find(&same, u), find(&same, v));
            if u != v {
                *same.get_mut(u.max(v).checked_sub(base)? as usize)? = u.min(v);
                welded = true;
            }
        }
    }
    if welded {
        for r in parts.iter_mut().flatten() {
            r.iter_mut().for_each(|v| *v = find(&same, *v));
            r.dedup();
            while r.len() > 1 && r.first() == r.last() {
                r.pop();
            }
        }
        parts.iter_mut().for_each(|p| p.retain(|r| r.len() > 2));
    }
    let sliver = |r: &Ring| {
        let o = spot(r[0]);
        let area = (1..r.len() - 1).map(|i| (spot(r[i]) - o).cross(spot(r[i + 1]) - o)).sum::<DVec3>().length();
        area <= eps * ring(r).map(|(u, v)| spot(u).distance(spot(v))).fold(0.0, f64::max)
    };
    if parts.iter().flatten().any(sliver) {
        return None;
    }

    let mut m = Mesh { pos: [&a.pos[..], &b.pos[..], &pos[..]].concat(), ..Default::default() };
    let mut parts = groups.iter().zip(parts).peekable();
    let mut new = vec![];
    for of in 0..2 {
        let (s, flip) = (&sides[of], of == 1 && mode == BoolMode::Difference);
        for (f, face) in s.m.faces.iter().enumerate() {
            let attr = &attrs[if of == 0 { f } else { a.faces.len() + f }];
            let first = m.faces.len();
            let mut add = |mut v: Ring| {
                if flip {
                    v.reverse();
                }
                m.faces.push(Face { v, attr: attr.clone() });
            };
            if !s.cut[f] {
                if within[of][face.v[0] as usize] == keep[of] {
                    add(face.v.iter().map(|v| v + offset[of]).collect());
                }
                continue;
            }
            let own = |(g, _): &(&(usize, u32, &[_]), Vec<Ring>)| g.0 == of && s.tris[g.1 as usize].face == f as u32;
            while let Some((_, rings)) = parts.next_if(own) {
                rings.into_iter().for_each(&mut add);
            }
            new.push(first..m.faces.len());
        }
    }
    // Lined-up solids can leave spikes without width, which triangles would fold over.
    let folded = |f: &Face| {
        let area = m.area_vec(f).length();
        let sum: f64 = m.triangulate(f).iter().map(|t| t.map(|v| m.pos[v as usize])).map(|[a, b, c]| (b - a).cross(c - a).length()).sum();
        f.v.len() > 3 && sum - area > 1e-9 * area
    };
    if new.iter().cloned().flat_map(|r| &m.faces[r]).any(folded) {
        return None;
    }
    // Closed if it is so around the faces that were cut: elsewhere nothing changed.
    let mut near = vec![false; m.pos.len()];
    for (of, s) in sides.iter().enumerate() {
        s.m.faces.iter().zip(&s.cut).filter(|(_, cut)| **cut).flat_map(|(f, _)| &f.v).for_each(|&v| near[(v + offset[of]) as usize] = true);
    }
    for f in new.into_iter().flat_map(|r| &m.faces[r]) {
        if f.v.iter().enumerate().any(|(i, v)| f.v[..i].contains(v)) {
            return None;
        }
        f.v.iter().for_each(|&v| near[v as usize] = true);
    }
    let around: Vec<&[u32]> = m.faces.iter().map(|f| &f.v[..]).filter(|v| v.iter().filter(|&&v| near[v as usize]).count() > 1).collect();
    let whole = Edges::new(m.pos.len(), around.into_iter()).iter()
        .all(|((u, v), uses)| !(near[u as usize] && near[v as usize]) || matches!(uses, [a, b] if a.forward() != b.forward()));
    if m.faces.is_empty() || !whole {
        return None;
    }
    m.clean();
    debug_assert!(m.is_closed());
    Some(m)
}

fn contains(ring: &[DVec2], p: DVec2) -> bool {
    (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()])).filter(|(a, b)| (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x).count() % 2 == 1
}
