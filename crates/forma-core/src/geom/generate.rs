use super::*;
use rayon::prelude::*;
use crate::mesh::triangulate_2d;
use crate::op::V2;
use std::f64::consts::TAU;

fn circle(i: usize, n: usize) -> DVec2 {
    DVec2::from_angle(TAU * i as f64 / n as f64)
}

pub fn cuboid(node: &str, size: V3, segments: [u32; 3]) -> Result<Mesh> {
    let size = DVec3::from(size);
    for x in size.to_array() {
        positive(x, "box size")?;
    }
    let mut n = [0usize; 3];
    for k in 0..3 {
        n[k] = at_least(segments[k], 1, "box segments")?;
    }
    let [a, b, c] = n.map(|x| x as f64);
    cap(2.0 * (a * b + b * c + c * a))?;
    let mut m = Mesh::default();
    let mut ids: BTreeMap<[usize; 3], u32> = BTreeMap::new();
    let mut vert = |m: &mut Mesh, key: [usize; 3]| {
        *ids.entry(key).or_insert_with(|| {
            let t = DVec3::new(key[0] as f64 / a, key[1] as f64 / b, key[2] as f64 / c);
            m.vert((t - 0.5) * size)
        })
    };
    // (normal axis, at max end, u axis, v axis) with u x v pointing outward.
    for (name, w, hi, u, v) in [
        ("top", 2, true, 0, 1),
        ("bottom", 2, false, 1, 0),
        ("right", 0, true, 1, 2),
        ("left", 0, false, 2, 1),
        ("back", 1, true, 2, 0),
        ("front", 1, false, 0, 2),
    ] {
        let attr = tag(node, name);
        for j in 0..n[v] {
            for i in 0..n[u] {
                let q = [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(di, dj)| {
                    let mut key = [0; 3];
                    key[w] = if hi { n[w] } else { 0 };
                    key[u] = i + di;
                    key[v] = j + dj;
                    vert(&mut m, key)
                });
                m.face(q, &attr);
            }
        }
    }
    Ok(m)
}

pub fn sphere(node: &str, radius: f64, segments: u32, rings: u32) -> Result<Mesh> {
    positive(radius, "radius")?;
    let (s, r) = (at_least(segments, 3, "segments")?, at_least(rings, 2, "rings")?);
    cap(s as f64 * r as f64)?;
    let outline: Vec<DVec2> = (0..=r)
        .map(|i| {
            let a = std::f64::consts::PI * (i as f64 / r as f64 - 0.5);
            let x = if i == 0 || i == r { 0.0 } else { radius * a.cos() };
            DVec2::new(x, radius * a.sin())
        })
        .collect();
    let mut m = Mesh::default();
    lathe(&mut m, &outline, TAU, s, false, &tag(node, "surface"));
    Ok(m)
}

pub fn cylinder(node: &str, radius: f64, height: f64, top_radius: Option<f64>, segments: u32) -> Result<Mesh> {
    positive(radius, "radius")?;
    positive(height, "height")?;
    let top = top_radius.unwrap_or(radius);
    if top != 0.0 {
        positive(top, "top_radius")?;
    }
    let n = at_least(segments, 3, "segments")?;
    let mut m = Mesh::default();
    let ring = |m: &mut Mesh, r: f64, z: f64| -> Vec<u32> {
        (0..n).map(|i| m.vert((circle(i, n) * r).extend(z))).collect()
    };
    let lo = ring(&mut m, radius, -height / 2.0);
    let side = tag(node, "side");
    if top > 0.0 {
        let hi = ring(&mut m, top, height / 2.0);
        skin(&mut m, &lo, &hi, &side);
        m.face(hi, &tag(node, "top"));
    } else {
        let apex = m.vert(DVec3::Z * height / 2.0);
        for i in 0..n {
            m.face([lo[i], lo[(i + 1) % n], apex], &side);
        }
    }
    m.face(lo.into_iter().rev().collect::<Vec<_>>(), &tag(node, "bottom"));
    Ok(m)
}

pub fn torus(node: &str, radius: f64, tube: f64, segments: u32, tube_segments: u32) -> Result<Mesh> {
    positive(radius, "radius")?;
    positive(tube, "tube")?;
    if tube >= radius {
        bail!("tube ({tube}) must be smaller than radius ({radius}), or the torus intersects itself");
    }
    let (s, t) = (at_least(segments, 3, "segments")?, at_least(tube_segments, 3, "tube_segments")?);
    cap(s as f64 * t as f64)?;
    let outline: Vec<DVec2> = (0..t).map(|i| DVec2::new(radius, 0.0) + circle(i, t) * tube).collect();
    let mut m = Mesh::default();
    lathe(&mut m, &outline, TAU, s, true, &tag(node, "surface"));
    Ok(m)
}

pub fn plane(node: &str, size: V2, segments: [u32; 2]) -> Result<Mesh> {
    let size = DVec2::new(positive(size[0], "plane size")?, positive(size[1], "plane size")?);
    let (a, b) = (at_least(segments[0], 1, "segments")?, at_least(segments[1], 1, "segments")?);
    cap(a as f64 * b as f64)?;
    Ok(grid(size, a, b, &tag(node, "surface"), |_| 0.0))
}

/// Grid facing +Z, row-major with (a+1) vertices per row.
pub(super) fn grid(size: DVec2, a: usize, b: usize, attr: &Arc<Attr>, z: impl Fn(DVec2) -> f64 + Sync) -> Mesh {
    let w = (a + 1) as u32;
    let mut m = Mesh { pos: vec![DVec3::ZERO; (a + 1) * (b + 1)], ..Default::default() };
    m.pos.par_chunks_mut(a + 1).with_min_len(1024 / (a + 1) + 1).enumerate().for_each(|(j, row)| {
        for (i, v) in row.iter_mut().enumerate() {
            let p = (DVec2::new(i as f64 / a as f64, j as f64 / b as f64) - 0.5) * size;
            *v = p.extend(z(p));
        }
    });
    m.faces.reserve(a * b);
    for j in 0..b as u32 {
        for i in 0..a as u32 {
            let v = j * w + i;
            m.face([v, v + 1, v + w + 1, v + w], attr);
        }
    }
    m
}

fn segments_cross(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> bool {
    let side = |p: DVec2, q: DVec2, r: DVec2| {
        let s = (q - p).perp_dot(r - p);
        if s.abs() <= 1e-12 * (q - p).length() * (r - p).length() { 0.0 } else { s.signum() }
    };
    let (s1, s2, s3, s4) = (side(a, b, c), side(a, b, d), side(c, d, a), side(c, d, b));
    if s1 == 0.0 && s2 == 0.0 {
        let t = |p: DVec2| (p - a).dot(b - a) / (b - a).length_squared();
        return t(c).max(t(d)) >= 0.0 && t(c).min(t(d)) <= 1.0;
    }
    s1 * s2 <= 0.0 && s3 * s4 <= 0.0
}

/// A 2D outline with the requested winding; rejects degenerate and self-touching rings.
fn outline(points: &[V2], ccw: bool, what: &str) -> Result<Vec<DVec2>> {
    let mut p = vec![];
    for q in points {
        p.push(DVec2::new(finite(q[0], what)?, finite(q[1], what)?));
    }
    p.dedup();
    if p.len() > 1 && p.first() == p.last() {
        p.pop();
    }
    if p.len() < 3 {
        bail!("{what} needs at least 3 distinct points");
    }
    check_simple(std::slice::from_ref(&p), what)?;
    let area = signed_area(&p);
    if area.abs() < 1e-18 {
        bail!("{what} has no area");
    }
    if (area > 0.0) != ccw {
        p.reverse();
    }
    Ok(p)
}

fn check_simple(rings: &[Vec<DVec2>], what: &str) -> Result<()> {
    let edges: Vec<(usize, usize, DVec2, DVec2)> = rings
        .iter()
        .enumerate()
        .flat_map(|(r, p)| (0..p.len()).map(move |i| (r, i, p[i], p[(i + 1) % p.len()])))
        .collect();
    if edges.len() > 5000 {
        bail!("{what} has more than 5000 points; use fewer");
    }
    for (k, &(r, i, a, b)) in edges.iter().enumerate() {
        for &(s, j, c, d) in &edges[k + 1..] {
            let n = rings[r].len();
            let adjacent = r == s && (j == i + 1 || (i == 0 && j == n - 1));
            if !adjacent && segments_cross(a, b, c, d) {
                bail!("{what} intersects itself (or a hole touches the outline) near [{}, {}]", c.x, c.y);
            }
        }
    }
    Ok(())
}

fn inside(p: DVec2, ring: &[DVec2]) -> bool {
    let mut hit = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            hit = !hit;
        }
    }
    hit
}

pub fn extrude_profile(
    node: &str,
    points: &[V2],
    holes: &[Vec<V2>],
    height: f64,
    twist: f64,
    taper: f64,
    segments: u32,
) -> Result<Mesh> {
    positive(height, "height")?;
    finite(twist, "twist")?;
    positive(taper, "taper")?;
    let slices = at_least(segments, 1, "segments")?;
    let mut rings = vec![outline(points, true, "points")?];
    for h in holes {
        rings.push(outline(h, false, "hole")?);
    }
    check_simple(&rings, "profile")?;
    for h in 1..rings.len() {
        let p = rings[h][0];
        if !inside(p, &rings[0]) || (1..rings.len()).any(|k| k != h && inside(p, &rings[k])) {
            bail!("hole {} must lie inside the outline and outside the other holes", h - 1);
        }
    }
    let flat: Vec<DVec2> = rings.concat();
    let n = flat.len();
    cap(n as f64 * slices as f64 + n as f64 * 2.0)?;
    let mut m = Mesh::default();
    for s in 0..=slices {
        let t = s as f64 / slices as f64;
        let rot = DVec2::from_angle(twist.to_radians() * t);
        let k = 1.0 + (taper - 1.0) * t;
        for &p in &flat {
            m.vert(rot.rotate(p * k).extend(height * t));
        }
    }
    let mut start = 0;
    for (r, ring) in rings.iter().enumerate() {
        let attr = tag(node, if r == 0 { "side" } else { "hole" });
        for s in 0..slices {
            let row = |s: usize| (0..ring.len()).map(|i| (s * n + start + i) as u32).collect::<Vec<_>>();
            skin(&mut m, &row(s), &row(s + 1), &attr);
        }
        start += ring.len();
    }
    let (top, bottom) = (tag(node, "top"), tag(node, "bottom"));
    let up = (slices * n) as u32;
    if holes.is_empty() {
        m.face((0..n as u32).map(|i| up + i).collect::<Vec<_>>(), &top);
        m.face((0..n as u32).rev().collect::<Vec<_>>(), &bottom);
    } else {
        let starts: Vec<u32> = rings
            .iter()
            .scan(0, |s, r| {
                let at = *s;
                *s += r.len() as u32;
                Some(at)
            })
            .skip(1)
            .collect();
        let tris = triangulate_2d(&flat, &starts);
        if tris.len() != n + 2 * holes.len() - 2 {
            bail!("could not triangulate the profile; remove near-duplicate points or move holes away from the outline");
        }
        for [a, b, c] in tris {
            m.face([up + a, up + b, up + c], &top);
            m.face([c, b, a], &bottom);
        }
    }
    Ok(m)
}

/// Spins an [radius, z] outline around Z. Points with radius 0 become single pole vertices.
fn lathe(m: &mut Mesh, outline: &[DVec2], angle: f64, segments: usize, closed: bool, attr: &Arc<Attr>) -> Vec<Vec<u32>> {
    let full = angle >= TAU - 1e-9;
    let steps = if full { segments } else { segments + 1 };
    let rows: Vec<Vec<u32>> = outline
        .iter()
        .map(|p| {
            if p.x <= 1e-9 {
                vec![m.vert(DVec3::new(0.0, 0.0, p.y)); steps]
            } else {
                (0..steps)
                    .map(|k| m.vert((DVec2::from_angle(angle * k as f64 / segments as f64) * p.x).extend(p.y)))
                    .collect()
            }
        })
        .collect();
    let n = outline.len();
    for i in 0..n - usize::from(!closed) {
        let j = (i + 1) % n;
        for k in 0..segments {
            let l = (k + 1) % steps;
            let mut f = vec![rows[i][k], rows[i][l], rows[j][l], rows[j][k]];
            f.dedup();
            if f.first() == f.last() {
                f.pop();
            }
            if f.len() > 2 {
                m.face(f, attr);
            }
        }
    }
    rows
}

pub fn revolve(node: &str, points: &[V2], angle: f64, segments: u32, closed: bool) -> Result<Mesh> {
    positive(angle, "angle")?;
    if angle > 360.0 {
        bail!("angle must be at most 360, got {angle}");
    }
    let full = angle >= 360.0 - 1e-9;
    let segments = at_least(segments, if full { 3 } else { 1 }, "segments")?;
    let mut p = vec![];
    for q in points {
        let r = finite(q[0], "radius")?;
        if r < 0.0 {
            bail!("revolve points are [radius, z] and radius cannot be negative, got {r}");
        }
        p.push(DVec2::new(if r <= 1e-9 { 0.0 } else { r }, finite(q[1], "z")?));
    }
    p.dedup();
    if closed && p.len() > 1 && p.first() == p.last() {
        p.pop();
    }
    if p.len() < 2 || (closed && p.len() < 3) {
        bail!("revolve needs at least 2 distinct points (3 when closed)");
    }
    cap(p.len() as f64 * segments as f64)?;
    let solid = closed || (p[0].x == 0.0 && p[p.len() - 1].x == 0.0 && p.len() > 2);
    if solid {
        check_simple(std::slice::from_ref(&p), "revolve outline")?;
        if signed_area(&p) < 0.0 {
            p.reverse();
        }
    }
    let attr = tag(node, "surface");
    let mut m = Mesh::default();
    let rows = lathe(&mut m, &p, if full { TAU } else { angle.to_radians() }, segments, closed, &attr);
    if !full && solid {
        for (k, flip) in [(0, false), (segments, true)] {
            let mut cap_face: Vec<u32> = rows.iter().map(|r| r[k]).collect();
            if flip {
                cap_face.reverse();
            }
            m.face(cap_face, &attr);
        }
    }
    m.clean();
    if m.faces.is_empty() {
        bail!("the outline lies on the axis, so revolving it makes no surface");
    }
    Ok(m)
}

#[allow(clippy::too_many_arguments)]
pub fn sweep(
    node: &str,
    path: &[V3],
    radius: f64,
    profile: Option<&[V2]>,
    scales: &[f64],
    smooth: u32,
    closed: bool,
    segments: u32,
) -> Result<Mesh> {
    let mut pts = vec![];
    for &p in path {
        pts.push(vec3(p, "path")?);
    }
    if !scales.is_empty() && scales.len() != pts.len() {
        bail!("scales needs one value per path point ({}), got {}", pts.len(), scales.len());
    }
    let mut sc = vec![];
    for i in 0..pts.len() {
        sc.push(positive(*scales.get(i).unwrap_or(&1.0), "scales")?);
    }
    let mut i = 1;
    while i < pts.len() {
        if pts[i].distance(pts[i - 1]) < 1e-9 {
            pts.remove(i);
            sc.remove(i);
        } else {
            i += 1;
        }
    }
    if closed && pts.len() > 1 && pts[0].distance(pts[pts.len() - 1]) < 1e-9 {
        pts.pop();
        sc.pop();
    }
    if pts.len() < if closed { 3 } else { 2 } {
        bail!("sweep needs at least 2 distinct path points (3 when closed)");
    }
    let section = match profile {
        Some(p) => outline(p, true, "profile")?,
        None => {
            positive(radius, "radius")?;
            let n = at_least(segments, 3, "segments")?;
            (0..n).map(|i| circle(i, n) * radius).collect()
        }
    };
    let smooth = at_least(smooth, 1, "smooth")?;
    let spans = pts.len() - usize::from(!closed);
    cap(spans as f64 * smooth as f64 * section.len() as f64)?;
    let mut p = vec![];
    let mut s = vec![];
    for i in 0..spans {
        for k in 0..smooth {
            let t = k as f64 / smooth as f64;
            p.push(if smooth == 1 { pts[i] } else { catmull_rom(&pts, i, t, closed) });
            s.push(sc[i] + (sc[(i + 1) % sc.len()] - sc[i]) * t);
        }
    }
    if !closed {
        p.push(pts[pts.len() - 1]);
        s.push(sc[sc.len() - 1]);
    }
    let n = p.len();
    let dir = |i: usize| (p[(i + 1) % n] - p[i]).normalize_or_zero();
    let mut tangent = vec![];
    let mut mitre = vec![];
    for i in 0..n {
        let into = if i > 0 || closed { dir((i + n - 1) % n) } else { dir(0) };
        let out = if i + 1 < n || closed { dir(i) } else { into };
        let t = (into + out).normalize_or_zero();
        if t == DVec3::ZERO || into.dot(out) < -0.999 {
            bail!("the path doubles back on itself at point {i}; add intermediate points");
        }
        tangent.push(t);
        let bend = (out - into).normalize_or_zero();
        let stretch = if smooth == 1 && bend != DVec3::ZERO { (1.0 / t.dot(out).max(1e-6)).min(3.0) } else { 1.0 };
        mitre.push((bend, stretch));
    }
    let t0 = tangent[0];
    let first = if t0.z.abs() > 0.99 { DVec3::X } else { DVec3::Z.cross(t0) };
    let mut normal = vec![(first - t0 * first.dot(t0)).normalize()];
    // Double reflection keeps the frame from twisting along the path.
    for i in 0..if closed { n } else { n - 1 } {
        let j = (i + 1) % n;
        let (v1, r, t) = (p[j] - p[i], normal[i], tangent[i]);
        let c1 = v1.length_squared().max(1e-30);
        let rl = r - v1 * (2.0 / c1 * v1.dot(r));
        let tl = t - v1 * (2.0 / c1 * v1.dot(t));
        let v2 = tangent[j] - tl;
        let c2 = v2.length_squared();
        let next = if c2 < 1e-24 { rl } else { rl - v2 * (2.0 / c2 * v2.dot(rl)) };
        normal.push((next - tangent[j] * next.dot(tangent[j])).normalize_or_zero());
    }
    let residual =
        if closed { normal[n].cross(normal[0]).dot(t0).atan2(normal[n].dot(normal[0])) } else { 0.0 };
    let mut m = Mesh::default();
    let mut rings = vec![];
    for i in 0..n {
        let q = glam::DQuat::from_axis_angle(tangent[i], residual * i as f64 / n as f64);
        let x = q * normal[i];
        let y = tangent[i].cross(x);
        let (bend, stretch) = mitre[i];
        let ring: Vec<u32> = section
            .iter()
            .map(|c| {
                let mut o = (x * c.x + y * c.y) * s[i];
                o += bend * o.dot(bend) * (stretch - 1.0);
                m.vert(p[i] + o)
            })
            .collect();
        rings.push(ring);
    }
    let side = tag(node, "side");
    for i in 0..if closed { n } else { n - 1 } {
        skin(&mut m, &rings[i], &rings[(i + 1) % n], &side);
    }
    if !closed {
        m.face(rings[0].iter().rev().copied().collect::<Vec<_>>(), &tag(node, "start"));
        m.face(rings[n - 1].clone(), &tag(node, "end"));
    }
    Ok(m)
}

#[allow(clippy::too_many_arguments)]
pub fn helix(
    node: &str,
    radius: f64,
    pitch: f64,
    turns: f64,
    tube: f64,
    top_radius: Option<f64>,
    segments: u32,
    tube_segments: u32,
) -> Result<Mesh> {
    positive(radius, "radius")?;
    positive(pitch, "pitch")?;
    positive(turns, "turns")?;
    positive(tube, "tube")?;
    let top = positive(top_radius.unwrap_or(radius), "top_radius")?;
    let per_turn = at_least(segments, 3, "segments")?;
    let sides = at_least(tube_segments, 3, "tube_segments")?;
    let steps = (per_turn as f64 * turns).ceil().max(2.0);
    cap(steps * sides as f64)?;
    let path: Vec<V3> = (0..=steps as usize)
        .map(|i| {
            let t = i as f64 / steps;
            let p = DVec2::from_angle(TAU * turns * t) * (radius + (top - radius) * t);
            p.extend(pitch * turns * t).to_array()
        })
        .collect();
    let mut m = sweep(node, &path, tube, None, &[], 1, false, tube_segments)?;
    let floor = m.bounds().map_or(0.0, |(a, _)| a.z);
    m.pos.iter_mut().for_each(|p| p.z -= floor);
    Ok(m)
}

pub fn loft(node: &str, sections: &[Vec<V3>], smooth: u32) -> Result<Mesh> {
    let k = sections.first().map_or(0, |s| s.len());
    if sections.len() < 2 || k < 3 {
        bail!("loft needs at least 2 sections of at least 3 points each");
    }
    if let Some(i) = sections.iter().position(|s| s.len() != k) {
        bail!("section {i} has {} points but section 0 has {k}; all sections need the same count", sections[i].len());
    }
    let smooth = at_least(smooth, 1, "smooth")?;
    cap((sections.len() - 1) as f64 * smooth as f64 * k as f64)?;
    let mut columns = vec![vec![]; k];
    for s in sections {
        for (i, &p) in s.iter().enumerate() {
            columns[i].push(vec3(p, "sections")?);
        }
    }
    let mut m = Mesh::default();
    let mut rings: Vec<Vec<u32>> = vec![];
    for i in 0..sections.len() {
        for j in 0..if i + 1 < sections.len() { smooth } else { 1 } {
            let t = j as f64 / smooth as f64;
            let ring = columns
                .iter()
                .map(|c| m.vert(if j == 0 { c[i] } else { catmull_rom(c, i, t, false) }))
                .collect();
            rings.push(ring);
        }
    }
    let side = tag(node, "side");
    for w in rings.windows(2) {
        skin(&mut m, &w[0], &w[1], &side);
    }
    m.face(rings[0].iter().rev().copied().collect::<Vec<_>>(), &tag(node, "start"));
    m.face(rings[rings.len() - 1].clone(), &tag(node, "end"));
    if m.volume() < 0.0 {
        m.flip();
    }
    Ok(m)
}

pub fn raw(
    node: &str,
    positions: &[V3],
    faces: &[Vec<u32>],
    tags: &BTreeMap<String, Vec<u32>>,
    materials: &BTreeMap<String, Vec<u32>>,
) -> Result<Mesh> {
    cap(faces.len() as f64)?;
    let mut attrs = vec![Attr { tags: [format!("{node}.surface")].into(), material: None }; faces.len()];
    let bad = |i: u32| anyhow::anyhow!("tags/materials refer to face {i}, but there are only {} faces", faces.len());
    for (name, list) in tags {
        for &i in list {
            attrs.get_mut(i as usize).ok_or_else(|| bad(i))?.tags.insert(format!("{node}.{name}"));
        }
    }
    for (name, list) in materials {
        for &i in list {
            attrs.get_mut(i as usize).ok_or_else(|| bad(i))?.material = Some(name.clone());
        }
    }
    let mut m = Mesh::default();
    for &p in positions {
        m.vert(vec3(p, "positions")?);
    }
    let mut shared: HashMap<Attr, Arc<Attr>> = HashMap::new();
    for (i, (f, a)) in faces.iter().zip(attrs).enumerate() {
        let mut sorted = f.clone();
        sorted.sort_unstable();
        if sorted.windows(2).any(|w| w[0] == w[1]) {
            bail!("face {i} repeats a vertex");
        }
        let a = shared.entry(a).or_insert_with_key(|a| Arc::new(a.clone())).clone();
        m.face(f.clone(), &a);
    }
    m.check()?;
    Ok(m)
}
