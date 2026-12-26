//! Voxel remesh: winding-number occupancy, surface nets, then projection back onto the source.
use super::organic::{level_set, surface_nets};
use super::*;
use rayon::prelude::*;

/// Ericson, Real-Time Collision Detection 5.1.5.
fn closest_on(p: DVec3, [a, b, c]: [DVec3; 3]) -> DVec3 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let k = 1.0 / (va + vb + vc);
    a + ab * (vb * k) + ac * (vc * k)
}

/// Bounding-volume tree over triangles: a node is a leaf run, or has children at `kids` and `kids + 1`.
struct Node {
    lo: DVec3,
    hi: DVec3,
    start: usize,
    end: usize,
    kids: usize,
}

fn build(tris: &mut [[DVec3; 3]], nodes: &mut Vec<Node>, at: usize) {
    let (start, end) = (nodes[at].start, nodes[at].end);
    let all = tris[start..end].iter().flatten();
    let (lo, hi) = all.fold((DVec3::MAX, DVec3::MIN), |(a, b), &p| (a.min(p), b.max(p)));
    (nodes[at].lo, nodes[at].hi) = (lo, hi);
    if end - start <= 8 {
        return;
    }
    let size = hi - lo;
    let axis = if size.x >= size.y && size.x >= size.z { 0 } else if size.y >= size.z { 1 } else { 2 };
    let half = (end - start) / 2;
    let key = |t: &[DVec3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
    tris[start..end].select_nth_unstable_by(half, |a, b| key(a).total_cmp(&key(b)));
    let kids = nodes.len();
    nodes[at].kids = kids;
    for (start, end) in [(start, start + half), (start + half, end)] {
        nodes.push(Node { lo, hi, start, end, kids: 0 });
    }
    build(tris, nodes, kids);
    build(tris, nodes, kids + 1);
}

/// Nearest surface point closer than `reach`.
fn nearest(tris: &[[DVec3; 3]], nodes: &[Node], p: DVec3, reach: f64) -> Option<DVec3> {
    let mut best = (reach * reach, None);
    let mut stack = vec![0];
    while let Some(i) = stack.pop() {
        let n = &nodes[i];
        if p.distance_squared(p.clamp(n.lo, n.hi)) > best.0 {
            continue;
        }
        if n.kids == 0 {
            for t in &tris[n.start..n.end] {
                let q = closest_on(p, *t);
                let d = p.distance_squared(q);
                if d <= best.0 {
                    best = (d, Some(q));
                }
            }
        } else {
            stack.extend([n.kids, n.kids + 1]);
        }
    }
    best.1
}

pub fn remesh(node: &str, input: &Mesh, size: f64) -> Result<Mesh> {
    positive(size, "size")?;
    let mut welded;
    let mut input = input;
    let diagonal = input.bounds().map_or(1.0, |(a, b)| (b - a).length());
    if !input.is_closed() {
        welded = input.clone();
        welded.weld(diagonal * 1e-7);
        input = &welded;
        if !input.is_closed() {
            bail!("remesh needs a closed solid; add a repair node (or solidify an open surface) before it");
        }
    }
    let (min, max) = input.bounds().unwrap_or_default();
    let longest = (max - min).max_element();
    if longest / size > 256.0 {
        bail!("size {size} is too small for a shape {longest} m long; use at least {}", longest / 256.0);
    }
    let cell = size;
    // An uneven margin keeps flat faces off the grid planes.
    let lo = min - cell * 1.5137;
    let n = ((max + cell * 1.5 - lo) / cell).ceil().as_uvec3();
    let n = [n.x as usize, n.y as usize, n.z as usize];
    if n.iter().map(|&n| (n + 1) as f64).product::<f64>() > 3e7 {
        bail!("size {size} needs too many cells for this shape; use a larger size");
    }
    let (w, h, d) = (n[0] + 1, n[1] + 1, n[2] + 1);
    let mut tris: Vec<[DVec3; 3]> = input.triangles().iter().map(|(t, _)| t.map(|i| input.pos[i as usize])).collect();

    // Signed crossings of one +Z ray per grid column; the jitter keeps rays off shared edges.
    let jitter = DVec2::new(1.27e-5, 0.93e-5) * cell;
    let origin = lo.truncate() + jitter;
    let mut columns: Vec<Vec<(f64, i32)>> = vec![vec![]; w * h];
    for &[a, b, c] in &tris {
        let [p, q, r] = [a, b, c].map(|v| v.truncate());
        let area = (q - p).perp_dot(r - p);
        if area == 0.0 {
            continue;
        }
        let first = ((p.min(q).min(r) - origin) / cell).ceil().max(DVec2::ZERO);
        let last = ((p.max(q).max(r) - origin) / cell).floor().max(DVec2::splat(-1.0));
        for j in first.y as usize..(last.y + 1.0).min(h as f64) as usize {
            for i in first.x as usize..(last.x + 1.0).min(w as f64) as usize {
                let s = origin + DVec2::new(i as f64, j as f64) * cell;
                let u = (r - q).perp_dot(s - q) / area;
                let v = (p - r).perp_dot(s - r) / area;
                let t = 1.0 - u - v;
                if u >= 0.0 && v >= 0.0 && t >= 0.0 {
                    let z = a.z * u + b.z * v + c.z * t;
                    columns[i + w * j].push((z, if area < 0.0 { 1 } else { -1 }));
                }
            }
        }
    }
    let mut field = vec![1.0; w * h * d];
    for (c, list) in columns.iter_mut().enumerate() {
        list.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let (mut next, mut winding) = (0, 0);
        for k in 0..d {
            let z = lo.z + k as f64 * cell;
            while next < list.len() && list[next].0 < z {
                winding += list[next].1;
                next += 1;
            }
            if winding > 0 {
                field[c + w * h * k] = -1.0;
            }
        }
    }

    let mut nodes = vec![Node { lo: DVec3::ZERO, hi: DVec3::ZERO, start: 0, end: tris.len(), kids: 0 }];
    build(&mut tris, &mut nodes, 0);
    let project = |p: DVec3| nearest(&tris, &nodes, p, cell).unwrap_or(p);
    let material = input.faces[0].attr.material.clone();
    let material = input.faces.iter().all(|f| f.attr.material == material).then_some(material).flatten();
    let attr = Arc::new(Attr { tags: [format!("{node}.surface")].into(), material });
    let mut m = surface_nets(&field, lo, cell, n, &attr, |p, _, _| p)?;
    if m.faces.is_empty() {
        bail!("nothing is left after remeshing: the shape is thinner than one cell; use a smaller size");
    }
    if !m.is_closed() {
        // Cells that surface nets cannot separate: triangles from the same field instead.
        let sdf = |p: DVec3| {
            let q = ((p - lo) / cell).round().max(DVec3::ZERO).as_uvec3();
            field[(q.x as usize).min(n[0]) + w * ((q.y as usize).min(n[1]) + h * (q.z as usize).min(n[2]))]
        };
        let hi = lo + DVec3::new(n[0] as f64, n[1] as f64, n[2] as f64) * cell;
        m = level_set(&sdf, lo, hi, cell, &attr)?;
    }
    m.pos.par_iter_mut().with_min_len(512).for_each(|p| *p = project(*p));
    Ok(m)
}
