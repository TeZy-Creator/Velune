//! The skin of a liquid: particles become one smooth surface.
use crate::geom;
use crate::mesh::{Attr, Mesh};
use crate::op::Op;
use anyhow::Result;
use glam::{DVec3, IVec3, Vec3};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Groups of particles that hang together. A drop far away gets a grid of its own, not one that spans the room.
fn islands(x: &[Vec3], size: f32) -> Vec<Vec<Vec3>> {
    let mut cells: FxHashMap<IVec3, Vec<u32>> = FxHashMap::default();
    let cell = |p: Vec3| (p / size).floor().as_ivec3();
    x.iter().enumerate().for_each(|(i, &p)| cells.entry(cell(p)).or_default().push(i as u32));
    let mut out = vec![];
    for &p in x {
        let (mut todo, mut all) = (vec![cell(p)], vec![]);
        while let Some(c) = todo.pop() {
            if let Some(own) = cells.remove(&c) {
                all.extend(own.into_iter().map(|i| x[i as usize]));
                todo.extend((0..27).map(|k| c + IVec3::new(k % 3 - 1, k / 3 % 3 - 1, k / 9 - 1)));
            }
        }
        if !all.is_empty() {
            out.push(all);
        }
    }
    out
}

pub fn surface(x: &[Vec3], gap: f32, attr: &Arc<Attr>) -> Result<Mesh> {
    let reach = gap * 2.0;
    let mut out = Mesh::default();
    // A splash is mostly single drops, and those are balls.
    let (drops, bodies): (Vec<_>, Vec<_>) = islands(x, reach * 1.2).into_iter().partition(|own| own.len() == 1);
    for own in bodies {
        let (lo, hi) = own.iter().fold((own[0], own[0]), |(a, b), &p| (a.min(p), b.max(p)));
        let (lo, hi) = (lo - reach * 1.2, hi + reach * 1.2);
        // A splash all over the place gets bigger cells instead of a huge grid.
        let cell = (gap * 0.85).max(((hi - lo).element_product() / 4e6).cbrt());
        let n = ((hi - lo) / cell).ceil().as_uvec3().to_array().map(|n| n as usize);
        let w = [n[0] + 1, n[1] + 1, n[2] + 1];
        // Distance to the weighted middle of the particles nearby (Zhu and Bridson).
        let mut sums = vec![[0f32; 4]; w[0] * w[1] * w[2]];
        for &p in &own {
            let (a, b) = (((p - reach - lo) / cell).ceil().as_uvec3(), ((p + reach - lo) / cell).floor().as_uvec3());
            for k in a.z as usize..=(b.z as usize).min(n[2]) {
                for j in a.y as usize..=(b.y as usize).min(n[1]) {
                    for i in a.x as usize..=(b.x as usize).min(n[0]) {
                        let at = lo + Vec3::new(i as f32, j as f32, k as f32) * cell;
                        let q = 1.0 - at.distance_squared(p) / (reach * reach);
                        if q > 0.0 {
                            let q = q * q * q;
                            let s = &mut sums[i + w[0] * (j + w[1] * k)];
                            // Relative to the corner, because single precision counts here.
                            let d = (p - lo) * q;
                            (s[0], s[1], s[2], s[3]) = (s[0] + d.x, s[1] + d.y, s[2] + d.z, s[3] + q);
                        }
                    }
                }
            }
        }
        let field: Vec<f64> = sums.iter().enumerate().map(|(at, s)| {
            if s[3] <= 1e-6 {
                return reach as f64;
            }
            let p = Vec3::new((at % w[0]) as f32, (at / w[0] % w[1]) as f32, (at / w[0] / w[1]) as f32) * cell;
            (p.distance(Vec3::new(s[0], s[1], s[2]) / s[3]) - gap * 0.72) as f64
        }).collect();
        out.append(&geom::surface_nets(&field, lo.as_dvec3(), cell as f64, n, attr, |p: DVec3, _, _| p)?);
    }
    if !out.faces.is_empty() {
        out = geom::run(&Op::Smooth { select: Default::default(), iterations: 3, strength: 0.6 }, "", &[Arc::new(out)])?;
    }
    let mut ball = geom::run(&Op::Sphere { radius: gap as f64 * 0.6, segments: 8, rings: 6 }, "", &[])?;
    ball.faces.iter_mut().for_each(|f| f.attr = attr.clone());
    for drop in drops {
        let from = out.pos.len();
        out.append(&ball);
        out.pos[from..].iter_mut().for_each(|p| *p += drop[0].as_dvec3());
    }
    Ok(out)
}

/// Points inside a closed mesh, `gap` apart.
pub fn fill(m: &Mesh, gap: f64) -> Vec<DVec3> {
    let Some((lo, hi)) = m.bounds() else { return vec![] };
    let n = ((hi - lo) / gap).ceil().max(DVec3::ONE);
    let (nx, ny) = (n.x as usize, n.y as usize);
    // Centred, and next to edges and corners of the mesh instead of on them.
    let start = (lo + hi - (n - 1.0) * gap) / 2.0 + DVec3::new(1.13e-5, 0.71e-5, 0.0) * gap;
    let mut hits: Vec<Vec<f64>> = vec![vec![]; nx * ny];
    for (t, _) in m.triangles() {
        let [a, b, c] = t.map(|i| m.pos[i as usize]);
        let (p, q) = (a.min(b).min(c), a.max(b).max(c));
        let turn = (b - a).truncate().perp_dot((c - a).truncate());
        if turn == 0.0 {
            continue;
        }
        let range = |lo: f64, hi: f64, s: f64, n: usize| ((lo - s) / gap).ceil().max(0.0) as usize..(((hi - s) / gap).floor() + 1.0).clamp(0.0, n as f64) as usize;
        for j in range(p.y, q.y, start.y, ny) {
            for i in range(p.x, q.x, start.x, nx) {
                let at = start.truncate() + glam::DVec2::new(i as f64, j as f64) * gap;
                let u = (at - a.truncate()).perp_dot((c - a).truncate()) / turn;
                let v = (b - a).truncate().perp_dot(at - a.truncate()) / turn;
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
                    hits[i + nx * j].push(a.z + (b.z - a.z) * u + (c.z - a.z) * v);
                }
            }
        }
    }
    let mut out = vec![];
    for (at, z) in hits.iter_mut().enumerate() {
        z.sort_by(f64::total_cmp);
        let (x, y) = (start.x + (at % nx) as f64 * gap, start.y + (at / nx) as f64 * gap);
        for pair in z.as_chunks::<2>().0 {
            let first = ((pair[0] - start.z) / gap).ceil() as i64;
            out.extend((first..).map(|k| start.z + k as f64 * gap).take_while(|z| *z < pair[1]).map(|z| DVec3::new(x, y, z)));
        }
    }
    out
}
