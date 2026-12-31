//! Breaks solids into the cells around random points, small ones where they were hit (Voronoi).
use crate::geom;
use crate::mesh::Mesh;
use crate::op::{BoolMode, Keep, Op};
use glam::DVec3;
use rayon::prelude::*;
use std::sync::Arc;

/// Parts of one or more members that stay together: the number of the member and its geometry.
pub type Shard = Vec<(usize, Mesh)>;

fn random(state: &mut u64) -> f64 {
    *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (*state >> 40) as f64 / (1u64 << 24) as f64
}

/// Points on the surface, dense around `hit`.
fn seeds(members: &[Mesh], hit: DVec3, count: usize) -> Vec<DVec3> {
    let tris: Vec<[DVec3; 3]> = members.iter().flat_map(|m| m.triangles().into_iter().map(|t| t.0.map(|i| m.pos[i as usize]))).collect();
    let mut sum = 0.0;
    let upto: Vec<f64> = tris.iter().map(|[a, b, c]| { sum += (b - a).cross(c - a).length(); sum }).collect();
    let size = members.iter().filter_map(Mesh::bounds).map(|(a, b)| (b - a).length()).fold(0.0, f64::max);
    let mut state = 7;
    let mut out: Vec<DVec3> = vec![];
    for _ in 0..count {
        let any = |_| {
            let [a, b, c] = tris[upto.partition_point(|&x| x < random(&mut state) * sum).min(tris.len() - 1)];
            let (u, v) = (random(&mut state), random(&mut state));
            let (u, v) = if u + v > 1.0 { (1.0 - u, 1.0 - v) } else { (u, v) };
            a + (b - a) * u + (c - a) * v
        };
        // The best of a few: far from the others, for how far it is from the hit.
        let room = |p: &DVec3| out.iter().map(|q| p.distance(*q)).fold(size, f64::min) / (p.distance(hit) + size * 0.12);
        let best = (0..24).map(any).map(|p| (room(&p), p)).max_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(best.map(|b| b.1));
    }
    out
}

/// The space nearer to seed `i` than to any other, inside a box.
fn cell(seeds: &[DVec3], i: usize, (lo, hi): (DVec3, DVec3)) -> anyhow::Result<Mesh> {
    let own = seeds[i];
    let room = (hi - lo) * 0.01 + 1e-4;
    let mut out = geom::run(&Op::Box { size: (hi - lo + room * 2.0).to_array(), segments: [1; 3] }, "inside", &[])?;
    out.pos.iter_mut().for_each(|p| *p += (lo + hi) / 2.0);
    let mut others: Vec<DVec3> = seeds.iter().copied().filter(|s| *s != own).collect();
    others.sort_by(|a, b| a.distance_squared(own).total_cmp(&b.distance_squared(own)));
    for o in others {
        let far = out.pos.iter().map(|p| p.distance(own)).fold(0.0, f64::max);
        if o.distance(own) > far * 2.0 {
            break;
        }
        out = geom::run(&Op::Cut { origin: ((own + o) / 2.0).to_array(), normal: (o - own).to_array(), keep: Keep::Below }, "inside", &[Arc::new(out)])?;
    }
    Ok(out)
}

/// Parts of a mesh that do not hang together.
fn pieces(m: Mesh) -> Vec<Mesh> {
    let mut up: Vec<u32> = (0..m.pos.len() as u32).collect();
    fn top(up: &mut [u32], mut i: u32) -> u32 {
        while up[i as usize] != i {
            up[i as usize] = up[up[i as usize] as usize];
            i = up[i as usize];
        }
        i
    }
    for f in &m.faces {
        for &v in &f.v[1..] {
            let (a, b) = (top(&mut up, f.v[0]), top(&mut up, v));
            up[a as usize] = b;
        }
    }
    let mut roots: Vec<u32> = m.faces.iter().map(|f| f.v[0]).collect();
    roots.iter_mut().for_each(|r| *r = top(&mut up, *r));
    let mut all = roots.clone();
    all.sort_unstable();
    all.dedup();
    if all.len() < 2 {
        return vec![m];
    }
    all.into_iter().map(|r| {
        let mut own = Mesh { pos: m.pos.clone(), faces: m.faces.iter().zip(&roots).filter(|f| *f.1 == r).map(|f| f.0.clone()).collect(), clean: m.clean };
        own.clean();
        own
    }).collect()
}

/// `members` in one space, hit there at `hit`, broken into about `count` shards and never more than `most`.
/// Those that are not closed solids stay whole.
pub fn shatter(members: &[Mesh], closed: &[bool], hit: DVec3, count: usize, most: usize) -> Vec<Shard> {
    let seeds = seeds(members, hit, count);
    let nearest = |p: DVec3| (0..seeds.len()).min_by(|&a, &b| seeds[a].distance_squared(p).total_cmp(&seeds[b].distance_squared(p))).unwrap_or(0);
    let boxes: Vec<(DVec3, DVec3)> = members.iter().map(|m| m.bounds().unwrap_or_default()).collect();
    let all = boxes.iter().copied().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or_default();
    // Proven to be in order once, not once for each cell.
    let shared: Vec<Arc<Mesh>> = members.iter().zip(closed).map(|(m, c)| Arc::new(Mesh { clean: m.clean || *c && geom::apart_from_itself(m), ..m.clone() })).collect();
    let mut cells: Vec<Shard> = (0..seeds.len()).into_par_iter().map(|i| {
        let Ok(cell) = cell(&seeds, i, all).map(Arc::new) else { return vec![] };
        let (lo, hi) = cell.bounds().unwrap_or_default();
        let near = |k: &usize| closed[*k] && boxes[*k].0.cmple(hi).all() && boxes[*k].1.cmpge(lo).all();
        // No overlap is an error there; anything else shows in the volume below.
        let part = |k: usize| Some((k, geom::boolean(&["whole", "inside"], &[shared[k].clone(), cell.clone()], BoolMode::Intersection).ok()?));
        (0..members.len()).filter(near).filter_map(part).flat_map(|(k, m)| pieces(m).into_iter().map(move |m| (k, m))).collect()
    }).collect();
    for (k, m) in members.iter().enumerate() {
        let got: f64 = cells.iter().flatten().filter(|p| p.0 == k).map(|p| p.1.volume()).sum();
        if !closed[k] || (got / m.volume() - 1.0).abs() > 0.02 {
            cells.iter_mut().for_each(|c| c.retain(|p| p.0 != k));
            cells[nearest((boxes[k].0 + boxes[k].1) / 2.0)].push((k, m.clone()));
        }
    }
    // Parts of different members in a cell hold on to each other where they touch: a cup and its handle.
    let slack = (all.1 - all.0).length() * 1e-3;
    let mut out: Vec<Shard> = vec![];
    for cell in cells {
        let mut groups: Vec<Shard> = vec![];
        for part in cell {
            let (lo, hi) = part.1.bounds().unwrap_or_default();
            let touches = |g: &Shard| g.iter().any(|(k, m)| *k != part.0 && m.bounds().is_some_and(|(a, b)| (a - slack).cmple(hi).all() && (b + slack).cmpge(lo).all()));
            let (mut near, far): (Vec<Shard>, Vec<Shard>) = groups.into_iter().partition(touches);
            near.push(vec![part]);
            groups = far;
            groups.push(near.concat());
        }
        out.extend(groups);
    }
    let volume = |s: &Shard| s.iter().map(|p| p.1.volume().abs()).sum::<f64>();
    let middle = |s: &Shard| s[0].1.bounds().map_or(DVec3::ZERO, |(a, b)| (a + b) / 2.0);
    out.sort_by(|a, b| volume(b).total_cmp(&volume(a)));
    // Crumbs beyond the limit stay with the shard next to them.
    for crumb in out.split_off(out.len().min(most)) {
        let to = (0..out.len()).min_by(|&a, &b| middle(&out[a]).distance_squared(middle(&crumb)).total_cmp(&middle(&out[b]).distance_squared(middle(&crumb))));
        out[to.unwrap()].extend(crumb);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shards_make_up_the_whole() {
        let vase: Op = serde_json::from_str(r#"{"op":"revolve","points":[[0,0],[0.05,0],[0.08,0.1],[0.04,0.2],[0.036,0.2],[0.075,0.1],[0.046,0.006],[0,0.006]],"segments":48}"#).unwrap();
        let m = geom::run(&vase, "v", &[]).unwrap();
        let handle = geom::run(&Op::Box { size: [0.04, 0.01, 0.01], segments: [1; 3] }, "h", &[]).unwrap();
        let mut handle = handle;
        handle.pos.iter_mut().for_each(|p| *p += DVec3::new(0.09, 0.0, 0.1));
        let whole = m.volume() + handle.volume();
        let out = shatter(&[m, handle], &[true, true], DVec3::new(0.05, 0.0, 0.0), 20, 63);
        assert!((12..=63).contains(&out.len()), "{}", out.len());
        let parts: f64 = out.iter().flatten().map(|p| p.1.volume()).sum();
        assert!((parts / whole - 1.0).abs() < 1e-3, "{parts} {whole}");
        assert!(out.iter().flatten().all(|p| p.1.is_closed()));
        // The smallest are where it was hit.
        let far = |s: &Shard| s[0].1.pos.iter().map(|p| p.distance(DVec3::new(0.05, 0.0, 0.0))).fold(9.0, f64::min);
        let half = out.len() / 2;
        assert!(out[..half].iter().map(far).sum::<f64>() > out[half..].iter().map(far).sum::<f64>());
        assert_eq!(shatter(&[geom::run(&vase, "v", &[]).unwrap()], &[true], DVec3::ZERO, 20, 5).len(), 5);
    }
}
