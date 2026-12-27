//! Quick proof that a surface does not pass through itself, in plain floating point with a safety margin.
//! "No" means unproven: the exact test of the boolean library then decides. It is a hundred times slower.
use super::*;
use crate::mesh::{CHUNK, each};
use rayon::prelude::*;

#[derive(Clone, Copy)]
struct Tri {
    id: [u32; 3],
    p: [DVec3; 3],
    n: DVec3,
    lo: DVec3,
    hi: DVec3,
}

/// Triangles per leaf of the tree.
const LEAF: usize = 4;

/// Triangles in space-filling order under a full binary tree: node `i` has the children `2i` and `2i + 1`.
struct Tree {
    tris: Vec<Tri>,
    boxes: Vec<(DVec3, DVec3)>,
    /// First leaf node.
    leaves: usize,
}

impl Tree {
    fn new(tris: Vec<Tri>, lo: DVec3, size: f64) -> Tree {
        let spread = |x: u32| {
            let mut x = u64::from(x) & 0x1f_ffff;
            for (shift, mask) in [(32, 0x1f00000000ffff), (16, 0x1f0000ff0000ff), (8, 0x100f00f00f00f00f), (4, 0x10c30c30c30c30c3), (2, 0x1249249249249249)] {
                x = (x | x << shift) & mask;
            }
            x
        };
        let code = |(i, t): (usize, &Tri)| {
            let q = (((t.lo + t.hi) / 2.0 - lo) / size * 2_000_000.0).max(DVec3::ZERO).as_uvec3();
            (spread(q.x) | spread(q.y) << 1 | spread(q.z) << 2, i as u32)
        };
        let n = tris.len();
        let mut order = each(n, n, |i| code((i, &tris[i])));
        if n < CHUNK { order.sort_unstable() } else { order.par_sort_unstable() }
        let tris = each(n, n, |i| tris[order[i].1 as usize]);
        let leaves = tris.len().div_ceil(LEAF).next_power_of_two();
        let mut boxes = vec![(DVec3::MAX, DVec3::MIN); 2 * leaves];
        let join = |a: (DVec3, DVec3), b: (DVec3, DVec3)| (a.0.min(b.0), a.1.max(b.1));
        for (i, run) in tris.chunks(LEAF).enumerate() {
            boxes[leaves + i] = run.iter().map(|t| (t.lo, t.hi)).reduce(join).unwrap();
        }
        for i in (1..leaves).rev() {
            boxes[i] = join(boxes[2 * i], boxes[2 * i + 1]);
        }
        Tree { tris, boxes, leaves }
    }

    fn run(&self, leaf: usize) -> &[Tri] {
        let from = ((leaf - self.leaves) * LEAF).min(self.tris.len());
        &self.tris[from..(from + LEAF).min(self.tris.len())]
    }

    /// Whether everything below a node keeps apart from itself.
    fn alone(&self, i: usize, eps: f64) -> bool {
        if i >= self.leaves {
            let run = self.run(i);
            return run.iter().enumerate().all(|(k, s)| run[k + 1..].iter().all(|t| clear(s, t) || apart(s, t, eps)));
        }
        let (a, b) = (2 * i, 2 * i + 1);
        // Large branches are worth another core.
        if i < 32 && self.tris.len() > 600 {
            let (x, (y, z)) = rayon::join(|| self.alone(a, eps), || rayon::join(|| self.alone(b, eps), || self.two(a, b, eps)));
            return x && y && z;
        }
        self.alone(a, eps) && self.alone(b, eps) && self.two(a, b, eps)
    }

    fn two(&self, i: usize, j: usize, eps: f64) -> bool {
        let ((a, b), (c, d)) = (self.boxes[i], self.boxes[j]);
        if a.cmpgt(d).any() || b.cmplt(c).any() {
            return true;
        }
        match (i >= self.leaves, j >= self.leaves) {
            (true, true) => self.run(i).iter().all(|s| self.run(j).iter().all(|t| clear(s, t) || apart(s, t, eps))),
            (true, false) => self.two(i, 2 * j, eps) && self.two(i, 2 * j + 1, eps),
            (false, true) => self.two(2 * i, j, eps) && self.two(2 * i + 1, j, eps),
            _ => (0..4).all(|k| self.two(2 * i + (k & 1), 2 * j + (k >> 1), eps)),
        }
    }
}

fn clear(s: &Tri, t: &Tri) -> bool {
    t.lo.cmpgt(s.hi).any() || t.hi.cmplt(s.lo).any()
}

const ANGLE: f64 = 1e-9;

/// How much further than `eps` a corner must be from a plane for its direction to differ by `ANGLE` for sure.
const FAR: f64 = ANGLE / EPS;
/// `eps` in relation to the size of the mesh.
const EPS: f64 = 1e-11;

/// Whether two triangles certainly meet in nothing but the corners they share.
fn apart(s: &Tri, t: &Tri, eps: f64) -> bool {
    let (mut shared, mut count) = ([(0, 0); 3], 0);
    for i in 0..3 {
        for j in 0..3 {
            if s.id[i] == t.id[j] && count < 3 {
                shared[count] = (i, j);
                count += 1;
            }
        }
    }
    let (n, m) = (s.n, t.n);
    if n == DVec3::ZERO || m == DVec3::ZERO {
        return false;
    }
    match shared[..count] {
        [] => {
            // Most pairs are settled by one lying on one side of the other.
            let beside = |a: &Tri, b: &Tri| {
                let d = b.p.map(|p| (p - a.p[0]).dot(a.n));
                d[0].min(d[1]).min(d[2]) > eps || d[0].max(d[1]).max(d[2]) < -eps
            };
            if beside(s, t) || beside(t, s) {
                return true;
            }
            let e = |p: &[DVec3; 3]| [p[1] - p[0], p[2] - p[1], p[0] - p[2]];
            let (e, f) = (e(&s.p), e(&t.p));
            let splits = |axis: DVec3| {
                let l = axis.length();
                if l < 1e-14 {
                    return false;
                }
                let span = |p: &[DVec3; 3]| {
                    let d = p.map(|p| (p - s.p[0]).dot(axis) / l);
                    (d[0].min(d[1]).min(d[2]), d[0].max(d[1]).max(d[2]))
                };
                let ((a, b), (c, d)) = (span(&s.p), span(&t.p));
                b < c - eps || d < a - eps
            };
            e.iter().any(|&x| splits(n.cross(x))) || f.iter().any(|&x| splits(m.cross(x)))
                || e.iter().any(|&x| f.iter().any(|&y| splits(x.cross(y))))
        }
        [(i, j)] => {
            // Two fans from one point: look for a plane through it with one on each side.
            let v = s.p[i];
            let beside = |t: &Tri, j: usize, n: DVec3| {
                let d = [1, 2].map(|k| (t.p[(j + k) % 3] - v).dot(n));
                d[0].min(d[1]) > FAR * eps || d[0].max(d[1]) < -FAR * eps
            };
            if beside(t, j, n) || beside(s, i, m) {
                return true;
            }
            let a = [1, 2].map(|k| (s.p[(i + k) % 3] - v).normalize_or_zero());
            let b = [1, 2].map(|k| (t.p[(j + k) % 3] - v).normalize_or_zero());
            let splits = |k: DVec3| {
                let k = k.normalize_or_zero();
                if k == DVec3::ZERO {
                    return false;
                }
                let (x, y) = (a.map(|a| a.dot(k)), b.map(|b| b.dot(k)));
                let sides = |x: [f64; 2], y: [f64; 2]| x[0].max(x[1]) <= ANGLE && y[0].min(y[1]) >= -ANGLE;
                if !(sides(x, y) || sides(y, x)) {
                    return false;
                }
                let on = |d: [f64; 2]| d.map(|d| d.abs() <= ANGLE);
                match (on(x), on(y)) {
                    ([false, false], _) | (_, [false, false]) => true,
                    ([true, true], _) | (_, [true, true]) => false,
                    (p, q) => a[p[1] as usize].dot(b[q[1] as usize]) < 1.0 - 1e-12,
                }
            };
            splits(n) || splits(m) || a.iter().any(|&x| splits(n.cross(x))) || b.iter().any(|&x| splits(m.cross(x)))
                || a.iter().any(|&x| b.iter().any(|&y| splits(x.cross(y))))
        }
        [(i, j), (k, l)] => {
            // Neighbours: only folded flat onto each other do they overlap.
            let (p, q) = (s.p[3 - i - k], t.p[3 - j - l]);
            let v = s.p[i];
            if (q - v).dot(n).abs() > FAR * eps {
                return true;
            }
            let along = s.p[k] - v;
            let side = n.cross(along).normalize_or_zero();
            let (d, o) = ((q - v).normalize_or_zero(), (p - v).normalize_or_zero());
            d.dot(n).abs() > ANGLE || d.dot(side) * o.dot(side) < 0.0
        }
        _ => false,
    }
}

/// True only if the surface certainly does not cross, touch or overlap itself.
pub fn apart_from_itself(m: &Mesh) -> bool {
    let Some((lo, hi)) = m.bounds() else { return false };
    let size = (hi - lo).length().max(1e-300);
    let eps = size * EPS;
    let tri = |&(id, _): &([u32; 3], u32)| {
        let p = id.map(|i| m.pos[i as usize]);
        Tri { id, p, n: (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero(), lo: p[0].min(p[1]).min(p[2]) - eps, hi: p[0].max(p[1]).max(p[2]) + eps }
    };
    let list = m.triangles();
    let tris = each(list.len(), list.len(), |i| tri(&list[i]));
    // A speck without area proves nothing and would only be found late.
    if tris.is_empty() || tris.iter().any(|t| t.n == DVec3::ZERO) {
        return false;
    }
    Tree::new(tris, lo, size).alone(1, eps)
}

/// Whether boxes keep clear of each other, so that copies in them cannot touch.
pub fn boxes_apart(mut boxes: Vec<(DVec3, DVec3)>) -> bool {
    boxes.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
    boxes.iter().enumerate().all(|(i, a)| {
        let gap = (a.1 - a.0).length() * 1e-9;
        boxes[i + 1..].iter().take_while(|b| b.0.x <= a.1.x + gap).all(|b| a.0.cmpgt(b.1 + gap).any() || b.0.cmpgt(a.1 + gap).any())
    })
}
