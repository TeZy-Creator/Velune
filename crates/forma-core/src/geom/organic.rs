use super::generate::grid;
use super::*;
use glam::DMat3;
use crate::doc::euler;
use crate::mesh::{CHUNK, Lists};
use crate::op::{Axis, Blob, Brush, Deform, Stroke, V2};
use crate::select::Select;
use manifold_rust::linalg::Vec3;
use rayon::prelude::*;

// ---- noise ----------------------------------------------------------------------------------

/// Perlin-style 3D gradient noise, about -1..1.
fn noise(p: DVec3, seed: u32) -> f64 {
    const G: [[f64; 3]; 12] = [
        [1., 1., 0.], [-1., 1., 0.], [1., -1., 0.], [-1., -1., 0.], [1., 0., 1.], [-1., 0., 1.],
        [1., 0., -1.], [-1., 0., -1.], [0., 1., 1.], [0., -1., 1.], [0., 1., -1.], [0., -1., -1.],
    ];
    let cell = p.floor();
    let f = p - cell;
    let i = cell.as_i64vec3();
    let grad = |dx: i64, dy: i64, dz: i64| {
        let mut h = seed as u64;
        for c in [i.x.wrapping_add(dx), i.y.wrapping_add(dy), i.z.wrapping_add(dz)] {
            h = (h ^ c as u64).wrapping_mul(0x9E3779B97F4A7C15);
            h ^= h >> 29;
        }
        DVec3::from(G[(h % 12) as usize]).dot(f - DVec3::new(dx as f64, dy as f64, dz as f64))
    };
    let s = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let plane = |z| lerp(lerp(grad(0, 0, z), grad(1, 0, z), s.x), lerp(grad(0, 1, z), grad(1, 1, z), s.x), s.y);
    lerp(plane(0), plane(1), s.z)
}

/// Octaves of noise normalised to about -1..1; `ridged` gives 0..1 with sharp crests.
fn fbm(p: DVec3, octaves: u32, seed: u32, ridged: bool) -> f64 {
    let (mut sum, mut total, mut amp, mut freq) = (0.0, 0.0, 1.0, 1.0);
    for o in 0..octaves {
        let n = noise(p * freq + DVec3::splat(o as f64 * 17.31), seed);
        sum += amp * if ridged { (1.0 - n.abs()).powi(2) } else { n };
        total += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / total
}

fn check_octaves(octaves: u32) -> Result<()> {
    if !(1..=12).contains(&octaves) {
        bail!("octaves must be 1..12, got {octaves}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn terrain(
    node: &str,
    size: V2,
    height: f64,
    feature: f64,
    segments: u32,
    octaves: u32,
    ridged: bool,
    seed: u32,
    base: f64,
) -> Result<Mesh> {
    let size = DVec2::new(positive(size[0], "size")?, positive(size[1], "size")?);
    positive(height, "height")?;
    positive(feature, "feature")?;
    finite(base, "base")?;
    check_octaves(octaves)?;
    let s = at_least(segments, 1, "segments")?;
    cap(s as f64 * s as f64 + s as f64 * 4.0 + 1.0)?;
    let mut m = grid(size, s, s, &tag(node, "top"), |p| {
        let v = fbm((p / feature).extend(0.5), octaves, seed, ridged);
        let h = if ridged { v } else { v * 0.8 + 0.5 };
        h.clamp(0.0, 1.0) * height
    });
    if base > 0.0 {
        let (s, w) = (s as u32, s as u32 + 1);
        // Border of the grid, counter-clockwise seen from above.
        let border: Vec<u32> = (0..s)
            .chain((0..s).map(|j| j * w + s))
            .chain((0..s).map(|i| s * w + s - i))
            .chain((0..s).map(|j| (s - j) * w))
            .collect();
        let low: Vec<u32> = border
            .iter()
            .map(|&v| {
                let p = m.pos[v as usize];
                m.vert(DVec3::new(p.x, p.y, -base))
            })
            .collect();
        skin(&mut m, &low, &border, &tag(node, "side"));
        m.face(low.into_iter().rev().collect::<Vec<_>>(), &tag(node, "bottom"));
    }
    Ok(m)
}

// ---- blob -----------------------------------------------------------------------------------

struct Shape {
    subtract: bool,
    lo: DVec3,
    hi: DVec3,
    form: Form,
}

/// Prepared so that a point costs a few multiplications: a blob asks for millions of them.
enum Form {
    /// Middle, turn (if any), 1 / radii, 1 / radii², smallest radius.
    Ellipsoid(DVec3, Option<DMat3>, DVec3, DVec3, f64),
    /// End, way to the other end, 1 / length², radius, how the radius changes.
    Capsule(DVec3, DVec3, f64, f64, f64),
    /// Middle, turn, half size without the rounding, rounding.
    Box(DVec3, Option<DMat3>, DVec3, f64),
}

impl Shape {
    #[inline(always)]
    fn sdf(&self, p: DVec3) -> f64 {
        let local = |c: DVec3, turn: &Option<DMat3>| turn.map_or(p - c, |t| t * (p - c));
        match &self.form {
            Form::Ellipsoid(c, turn, r, r2, least) => {
                let q = local(*c, turn);
                let (k0, k1) = ((q * *r).length(), (q * *r2).length());
                if k1 < 1e-12 { -least } else { k0 * (k0 - 1.0) / k1 }
            }
            Form::Capsule(a, ab, len, ra, grow) => {
                let q = p - *a;
                let h = (q.dot(*ab) * len).clamp(0.0, 1.0);
                (q - *ab * h).length() - (ra + grow * h)
            }
            Form::Box(c, turn, half, round) => {
                let q = local(*c, turn).abs() - *half;
                q.max(DVec3::ZERO).length() + q.max_element().min(0.0) - round
            }
        }
    }
}

fn shape(b: &Blob) -> Result<Shape> {
    let positive3 = |v: V3, name: &str| -> Result<DVec3> {
        for x in v {
            positive(x, name)?;
        }
        Ok(v.into())
    };
    let turn = |r: V3| -> Result<Option<DMat3>> {
        let r = vec3(r, "rotate")?;
        Ok((r != DVec3::ZERO).then(|| DMat3::from_quat(euler(r).inverse())))
    };
    Ok(match *b {
        Blob::Ellipsoid { center, radii, rotate, subtract } => {
            let (c, r) = (vec3(center, "center")?, positive3(radii, "radii")?);
            let reach = DVec3::splat(r.max_element());
            Shape { subtract, lo: c - reach, hi: c + reach, form: Form::Ellipsoid(c, turn(rotate)?, 1.0 / r, 1.0 / (r * r), r.min_element()) }
        }
        Blob::Capsule { a, b, ra, rb, subtract } => {
            let (a, b) = (vec3(a, "a")?, vec3(b, "b")?);
            positive(ra, "ra")?;
            positive(rb, "rb")?;
            let ab = b - a;
            let form = Form::Capsule(a, ab, 1.0 / ab.length_squared().max(1e-300), ra, rb - ra);
            Shape { subtract, lo: (a - ra).min(b - rb), hi: (a + ra).max(b + rb), form }
        }
        Blob::Box { center, size, round, rotate, subtract } => {
            let (c, half) = (vec3(center, "center")?, positive3(size, "size")? / 2.0);
            let round = finite(round, "round")?.clamp(0.0, half.min_element());
            let reach = DVec3::splat(half.length());
            Shape { subtract, lo: c - reach, hi: c + reach, form: Form::Box(c, turn(rotate)?, half - round, round) }
        }
    })
}

#[inline(always)]
fn smin(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0);
    a.min(b) - h * h / (4.0 * k)
}

pub fn blob(node: &str, shapes: &[Blob], blend: f64, resolution: u32) -> Result<Mesh> {
    finite(blend, "blend")?;
    if blend < 0.0 {
        bail!("blend cannot be negative");
    }
    if !(8..=256).contains(&resolution) {
        bail!("resolution must be 8..256, got {resolution}");
    }
    if shapes.len() > 200 {
        bail!("a blob takes at most 200 shapes; join several blobs instead");
    }
    let mut list: Vec<Shape> = shapes.iter().map(shape).collect::<Result<_>>()?;
    list.sort_by_key(|s| s.subtract); // stable: unions first, both in listed order
    let (mut lo, mut hi) = (DVec3::MAX, DVec3::MIN);
    for s in list.iter().filter(|s| !s.subtract) {
        lo = lo.min(s.lo);
        hi = hi.max(s.hi);
    }
    if lo.x > hi.x {
        bail!("blob needs at least one shape that is not subtracted");
    }
    let cell = (hi - lo).max_element() / resolution as f64;
    let sdf = |p: DVec3| {
        list.iter().fold(f64::MAX, |d, s| {
            let e = s.sdf(p);
            if s.subtract { -smin(-d, e, blend) } else { smin(d, e, blend) }
        })
    };
    // Blending swells the surface by at most blend/4 per union.
    let pad = 2.0 * cell + blend;
    let (lo, hi) = (lo - pad, hi + pad);
    let n = ((hi - lo) / cell).ceil().as_uvec3();
    let n = [n.x as usize, n.y as usize, n.z as usize];
    if n.iter().map(|&n| (n + 1) as f64).product::<f64>() > 3e7 {
        bail!("blend is too large for this resolution; lower blend or resolution");
    }
    let w = n[0] + 1;
    let mut field = vec![f64::MAX; w * (n[1] + 1) * (n[2] + 1)];
    let reach = blend + 2.0 * cell;
    field.par_chunks_mut(w).enumerate().for_each(|(row, out)| {
        let (j, k) = (row % (n[1] + 1), row / (n[1] + 1));
        let at = |i: usize| lo + DVec3::new(i as f64, j as f64, k as f64) * cell;
        // Nothing but air where the row misses the boxes of all solid shapes.
        let y = at(0);
        let near = list.iter().filter(|s| !s.subtract && y.y >= s.lo.y - reach && y.y <= s.hi.y + reach && y.z >= s.lo.z - reach && y.z <= s.hi.z + reach);
        let (from, to) = near.fold((f64::MAX, f64::MIN), |(a, b), s| (a.min(s.lo.x), b.max(s.hi.x)));
        for (i, v) in out.iter_mut().enumerate() {
            let p = at(i);
            if p.x >= from - reach && p.x <= to + reach {
                *v = sdf(p);
            }
        }
    });
    // Newton steps towards the surface, inside the cell so neighbouring quads cannot fold over.
    let refine = |mut p: DVec3, min: DVec3, max: DVec3| {
        for _ in 0..2 {
            let e = cell * 1e-3;
            let d = sdf(p);
            let g = DVec3::new(
                sdf(p + DVec3::X * e) - sdf(p - DVec3::X * e),
                sdf(p + DVec3::Y * e) - sdf(p - DVec3::Y * e),
                sdf(p + DVec3::Z * e) - sdf(p - DVec3::Z * e),
            ) / (2.0 * e);
            let step = (g * d / g.length_squared().max(1e-12)).clamp_length_max(cell / 2.0);
            p = (p - step).clamp(min, max);
        }
        p
    };
    let mut m = surface_nets(&field, lo, cell, n, &tag(node, "surface"), refine)?;
    if m.faces.is_empty() {
        bail!("the blob is empty: subtracted shapes remove everything, or shapes are thinner than one cell (raise resolution)");
    }
    if !m.is_closed() {
        m = level_set(&sdf, lo, hi, cell, &tag(node, "surface"))?;
    }
    Ok(m)
}

/// One vertex per cell crossed by the sign change of `field` (grid points, x fastest), moved by `refine`.
pub(super) fn surface_nets(
    field: &[f64],
    lo: DVec3,
    cell: f64,
    n: [usize; 3],
    attr: &Arc<Attr>,
    refine: impl Fn(DVec3, DVec3, DVec3) -> DVec3 + Sync,
) -> Result<Mesh> {
    let (w, h) = (n[0] + 1, n[1] + 1);
    let at = |i: usize, j: usize, k: usize| i + w * (j + h * k);
    let point = |i: usize, j: usize, k: usize| lo + DVec3::new(i as f64, j as f64, k as f64) * cell;
    let mut m = Mesh::default();
    // One slab of cells per task; joined in order, so the result does not depend on the machine.
    let slab = |k: usize| {
        let mut out: Vec<(usize, DVec3)> = vec![];
        for j in 0..n[1] {
            for i in 0..n[0] {
                let neg = |c: usize| field[at(i + (c & 1), j + (c >> 1 & 1), k + (c >> 2))] < 0.0;
                let first = neg(0);
                if (1..8).all(|c| neg(c) == first) {
                    continue;
                }
                let corner: [(DVec3, f64); 8] = std::array::from_fn(|c| {
                    let (x, y, z) = (i + (c & 1), j + (c >> 1 & 1), k + (c >> 2));
                    (point(x, y, z), field[at(x, y, z)])
                });
                let (mut sum, mut count) = (DVec3::ZERO, 0);
                for a in 0..8 {
                    for bit in [1, 2, 4] {
                        let b = a | bit;
                        let ((pa, va), (pb, vb)) = (corner[a], corner[b]);
                        if a != b && (va < 0.0) != (vb < 0.0) {
                            sum += pa.lerp(pb, va / (va - vb));
                            count += 1;
                        }
                    }
                }
                out.push((at(i, j, k), refine(sum / count as f64, corner[0].0, corner[7].0)));
            }
        }
        out
    };
    let slabs: Vec<_> = (0..n[2]).into_par_iter().map(slab).collect();
    cap(slabs.iter().map(Vec::len).sum::<usize>() as f64)?;
    let mut ids: Vec<u32> = vec![0; field.len()];
    for (cell, p) in slabs.into_iter().flatten() {
        ids[cell] = m.vert(p);
    }
    let stride = [1, w, w * h];
    let quads = |axis: usize, k: usize| {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut out: Vec<[u32; 4]> = vec![];
        for j in 0..=n[1] {
            for i in 0..=n[0] {
                let c = [i, j, k];
                if c[axis] == n[axis] || c[u] == 0 || c[v] == 0 || c[u] == n[u] || c[v] == n[v] {
                    continue;
                }
                let a = at(i, j, k);
                let (va, vb) = (field[a], field[a + stride[axis]]);
                if (va < 0.0) == (vb < 0.0) {
                    continue;
                }
                let mut q = [a - stride[u] - stride[v], a - stride[v], a, a - stride[u]].map(|c| ids[c]);
                if vb < 0.0 {
                    q.reverse();
                }
                out.push(q);
            }
        }
        out
    };
    let all: Vec<_> = (0..3 * (n[2] + 1)).into_par_iter().map(|i| quads(i / (n[2] + 1), i % (n[2] + 1))).collect();
    all.iter().flatten().for_each(|q| m.face(q, attr));
    Ok(m)
}

/// Guaranteed-manifold fallback (triangles) for the rare cells surface nets cannot separate.
pub(super) fn level_set(sdf: &dyn Fn(DVec3) -> f64, lo: DVec3, hi: DVec3, cell: f64, attr: &Arc<Attr>) -> Result<Mesh> {
    // The library wants a Sync closure and positive-inside values; sample through a cached grid.
    let n = ((hi - lo) / cell).ceil().as_uvec3();
    let (w, h, d) = (n.x as usize + 1, n.y as usize + 1, n.z as usize + 1);
    let mut field = Vec::with_capacity(w * h * d);
    for k in 0..d {
        for j in 0..h {
            for i in 0..w {
                field.push(sdf(lo + DVec3::new(i as f64, j as f64, k as f64) * cell));
            }
        }
    }
    let sample = |p: Vec3| {
        let q = (DVec3::new(p.x, p.y, p.z) - lo) / cell;
        let base = q.floor().max(DVec3::ZERO).as_uvec3();
        let (i, j, k) = ((base.x as usize).min(w - 2), (base.y as usize).min(h - 2), (base.z as usize).min(d - 2));
        let f = (q - DVec3::new(i as f64, j as f64, k as f64)).clamp(DVec3::ZERO, DVec3::ONE);
        let g = |x: usize, y: usize, z: usize| field[i + x + w * (j + y + h * (k + z))];
        let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
        let plane = |z| lerp(lerp(g(0, 0, z), g(1, 0, z), f.x), lerp(g(0, 1, z), g(1, 1, z), f.x), f.y);
        -lerp(plane(0), plane(1), f.z)
    };
    let bounds = manifold_rust::types::Box { min: Vec3::new(lo.x, lo.y, lo.z), max: Vec3::new(hi.x, hi.y, hi.z) };
    let solid = manifold_rust::manifold::Manifold::level_set_with_tolerance(sample, bounds, cell, 0.0, cell / 100.0);
    cap(solid.num_tri() as f64)?;
    let out = solid.get_mesh_gl64(-1);
    let stride = out.num_prop as usize;
    let mut m = Mesh::default();
    for p in out.vert_properties.chunks(stride) {
        m.vert(DVec3::new(p[0], p[1], p[2]));
    }
    for t in out.tri_verts.chunks(3) {
        m.face([t[0] as u32, t[1] as u32, t[2] as u32], attr);
    }
    if !m.is_closed() {
        bail!("could not mesh the blob cleanly; change resolution slightly");
    }
    Ok(m)
}

// ---- deformers ------------------------------------------------------------------------------

/// Neighbour lists; boundary vertices only see their boundary neighbours so outlines stay put.
fn neighbours(m: &Mesh) -> Lists {
    let edges = m.edges();
    let mut border = vec![false; m.pos.len()];
    for ((a, b), _) in edges.iter().filter(|(_, u)| u.len() == 1) {
        (border[a as usize], border[b as usize]) = (true, true);
    }
    let both = edges.iter().flat_map(|((a, b), u)| [(a, b, u.len()), (b, a, u.len())]);
    Lists::new(m.pos.len(), both.filter(|&(v, _, n)| n == 1 || !border[v as usize]).map(|(v, o, _)| (v, o)))
}

fn average(m: &Mesh, list: &[u32], v: usize) -> DVec3 {
    if list.is_empty() {
        m.pos[v]
    } else {
        list.iter().map(|&u| m.pos[u as usize]).sum::<DVec3>() / list.len() as f64
    }
}

pub fn smooth(input: &Mesh, select: &Select, iterations: u32, strength: f64) -> Result<Mesh> {
    if !(0.0..=1.0).contains(&strength) {
        bail!("strength must be 0..1, got {strength}");
    }
    if iterations > 1000 || iterations as f64 * input.pos.len() as f64 > 2e8 {
        bail!("too many iterations for this mesh; use fewer (at most 1000)");
    }
    let verts = super::verts(select, input)?;
    let near = neighbours(input);
    let mut m = input.clone();
    for _ in 0..iterations {
        let next: Vec<DVec3> = verts
            .par_iter()
            .with_min_len(CHUNK)
            .map(|&v| m.pos[v as usize].lerp(average(&m, near.of(v as usize), v as usize), strength))
            .collect();
        for (&v, p) in verts.iter().zip(next) {
            m.pos[v as usize] = p;
        }
    }
    Ok(m)
}

pub fn displace(input: &Mesh, select: &Select, strength: f64, feature: f64, octaves: u32, seed: u32) -> Result<Mesh> {
    finite(strength, "strength")?;
    positive(feature, "feature")?;
    check_octaves(octaves)?;
    let normals = input.vertex_normals();
    let mut m = input.clone();
    let verts = super::verts(select, input)?;
    let by = |&v: &u32| normals[v as usize] * strength * fbm(input.pos[v as usize] / feature, octaves, seed, false);
    let moves: Vec<DVec3> = verts.par_iter().with_min_len(1024).map(by).collect();
    verts.iter().zip(moves).for_each(|(&v, d)| m.pos[v as usize] += d);
    Ok(m)
}

pub fn deform(input: &Mesh, kind: Deform, axis: Axis, amount: f64) -> Result<Mesh> {
    finite(amount, "amount")?;
    let a = match axis {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Z => 2,
    };
    let mut m = input.clone();
    let Some((lo, hi)) = input.bounds() else { return Ok(m) };
    let len = hi[a] - lo[a];
    if len <= 1e-12 {
        bail!("the shape is flat along that axis; choose another axis");
    }
    let mid = (lo + hi) / 2.0;
    match kind {
        Deform::Twist => {
            let mut dir = DVec3::ZERO;
            dir[a] = 1.0;
            for p in &mut m.pos {
                let t = (p[a] - lo[a]) / len;
                *p = mid + glam::DQuat::from_axis_angle(dir, amount.to_radians() * t) * (*p - mid);
            }
        }
        Deform::Taper => {
            if amount < 0.0 {
                bail!("taper amount is the scale at the far end and cannot be negative");
            }
            for p in &mut m.pos {
                let k = 1.0 + (amount - 1.0) * (p[a] - lo[a]) / len;
                let mut s = mid + (*p - mid) * k;
                s[a] = p[a];
                *p = s;
            }
        }
        Deform::Bend => {
            let angle = amount.to_radians();
            if angle.abs() < 1e-9 {
                return Ok(m);
            }
            let b = if a == 2 { 0 } else { 2 };
            let radius = len / angle;
            for p in &mut m.pos {
                let (s, h) = (p[a] - lo[a], p[b] - mid[b]);
                let phi = s / radius;
                p[a] = lo[a] + (radius - h) * phi.sin();
                p[b] = mid[b] + radius - (radius - h) * phi.cos();
            }
        }
    }
    Ok(m)
}

pub fn sculpt(input: &Mesh, strokes: &[Stroke]) -> Result<Mesh> {
    if strokes.len() > 1000 || strokes.len() as f64 * input.pos.len() as f64 > 2e8 {
        bail!("too many strokes for this mesh; split them into several sculpt nodes (at most 1000)");
    }
    let needs = |brushes: &[Brush]| strokes.iter().any(|s| brushes.contains(&s.brush));
    let near = if needs(&[Brush::Smooth]) { neighbours(input) } else { Lists::new(0, std::iter::empty()) };
    let around = if needs(&[Brush::Inflate, Brush::Flatten]) { input.around() } else { Lists::new(0, std::iter::empty()) };
    let mut m = input.clone();
    for s in strokes {
        let c = vec3(s.center, "center")?;
        positive(s.radius, "radius")?;
        finite(s.strength, "strength")?;
        let offset = vec3(s.offset, "offset")?;
        if matches!(s.brush, Brush::Smooth | Brush::Flatten | Brush::Pinch) && !(0.0..=1.0).contains(&s.strength) {
            bail!("smooth, flatten and pinch need strength 0..1, got {}", s.strength);
        }
        let hit: Vec<(usize, f64)> = m
            .pos
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let r = p.distance(c) / s.radius;
                (r < 1.0).then(|| (i, (1.0 - r * r).powi(2)))
            })
            .collect();
        // Only where the brush is: the rest of the mesh does not matter to it.
        let normal = |i: usize| around.of(i).iter().map(|&f| m.area_vec(&m.faces[f as usize])).sum::<DVec3>().normalize_or_zero();
        let normals: Vec<DVec3> = if matches!(s.brush, Brush::Inflate | Brush::Flatten) { hit.iter().map(|h| normal(h.0)).collect() } else { vec![] };
        let (mut o, mut n, mut w) = (DVec3::ZERO, DVec3::ZERO, 0.0);
        if s.brush == Brush::Flatten {
            for (&(i, f), normal) in hit.iter().zip(&normals) {
                o += m.pos[i] * f;
                n += *normal * f;
                w += f;
            }
            o /= w.max(1e-300);
            n = n.normalize_or_zero();
        }
        let moved: Vec<DVec3> = hit
            .iter()
            .enumerate()
            .map(|(k, &(i, f))| {
                let p = m.pos[i];
                match s.brush {
                    Brush::Grab => p + offset * f,
                    Brush::Inflate => p + normals[k] * s.strength * f,
                    Brush::Smooth => p.lerp(average(&m, near.of(i), i), s.strength * f),
                    Brush::Flatten => p - n * (p - o).dot(n) * s.strength * f,
                    Brush::Pinch => p.lerp(c, s.strength * f),
                }
            })
            .collect();
        for (&(i, _), p) in hit.iter().zip(moved) {
            m.pos[i] = p;
        }
    }
    Ok(m)
}
