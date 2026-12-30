//! Pictures without a graphics card: plain colours, soft light from above and dark outlines. They take milliseconds
//! from a cold start, which is what an agent wants when it checks a shape.
use anyhow::Result;
use velune_core::doc::{Kind, hex};
use velune_core::eval::Pass;
use velune_core::inspect::corner_normals;
use velune_core::mesh::Mesh;
use velune_render::Camera;
use glam::{Mat4, Vec3, Vec4};
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

/// One object, ready to be seen from anywhere.
pub struct Part {
    points: Vec<Vec3>,
    tris: Vec<Tri>,
}

struct Tri {
    v: [u32; 3],
    /// Brightness of each corner.
    light: [f32; 3],
    normal: Vec3,
    color: [f32; 3],
    glass: bool,
    /// The other side is never seen.
    closed: bool,
}

/// Top, front, left, right, back, bottom: each a little darker, so that the sides of a box differ in every view.
fn light(n: Vec3) -> f32 {
    0.7 + n.dot(Vec3::new(-0.04, -0.1, 0.29))
}

fn part(pass: &Pass, id: &str) -> Result<Part> {
    let object = pass.object(id)?;
    let world = pass.world(id)?;
    let open = !pass.closed(&object);
    let mesh = &object.1;
    let points = pass.posed(id)?;
    let bent;
    let (normals, turn) = if pass.doc.object(id)?.rig.is_empty() {
        (corner_normals(mesh, 35.0), world.matrix3.inverse().transpose())
    } else {
        bent = Mesh { pos: points.clone(), faces: mesh.faces.clone(), clean: false };
        (corner_normals(&bent, 35.0), glam::DMat3::IDENTITY)
    };
    let mirrored = world.matrix3.determinant() < 0.0;
    let look = |material: &Option<String>| -> ([f32; 3], bool) {
        let Some(m) = material.as_ref().or(pass.doc.objects[id].material.as_ref()).and_then(|m| pass.doc.materials.get(m)) else { return ([184.0; 3], false) };
        let rgb = |c: &str| hex(c).unwrap_or([0.7; 3]).map(|x| x as f32 * 255.0);
        let mut c = rgb(&m.color);
        // The average of a pattern stands for it.
        if let (Some(_), Some(second)) = (&m.texture, &m.color2) {
            let d = rgb(second);
            c = [0, 1, 2].map(|k| c[k] * 0.65 + d[k] * 0.35);
        }
        if m.emissive_strength > 0.0 {
            let e = rgb(&m.emissive);
            c = [0, 1, 2].map(|k| c[k].max(e[k]) * 1.25);
        }
        (c, m.opacity < 0.6 || m.transmission > 0.5)
    };
    let mut last = (std::ptr::null(), ([0.0; 3], false));
    let mut tris = Vec::with_capacity(mesh.faces.len() * 2);
    for (mut v, f) in mesh.triangles() {
        let face = &mesh.faces[f as usize];
        if last.0 != Arc::as_ptr(&face.attr) {
            last = (Arc::as_ptr(&face.attr), look(&face.attr.material));
        }
        let own = normals.of(f as usize);
        let mut light = v.map(|v| {
            let k = face.v.iter().position(|x| *x == v).unwrap_or(0);
            light((turn * own[k]).as_vec3().normalize_or_zero())
        });
        if mirrored {
            v.swap(1, 2);
            light.swap(1, 2);
        }
        let [a, b, c] = v.map(|i| points[i as usize]);
        tris.push(Tri { v, light, normal: (b - a).cross(c - a).as_vec3().normalize_or_zero(), color: last.1.0, glass: last.1.1, closed: !open });
    }
    Ok(Part { points: points.iter().map(|p| p.as_vec3()).collect(), tris })
}

/// What the last draft was made of. Most of it is still true for the next one.
pub type Known = HashMap<u64, Arc<Part>>;

/// The visible objects of a document, all or those in `only`.
pub fn parts(pass: &Pass, only: Option<&BTreeSet<String>>, known: &Mutex<Known>) -> Vec<Arc<Part>> {
    let (ev, doc) = (pass.evaluator(), pass.doc);
    let ids: Vec<&String> = doc.objects.iter()
        .filter(|(id, o)| matches!(o.kind, Kind::Mesh { .. }) && doc.shown(id) && only.is_none_or(|k| k.contains(*id)))
        .map(|o| o.0).collect();
    let looks = serde_json::to_string(&doc.materials).unwrap_or_default();
    let old = std::mem::take(&mut *known.lock().unwrap());
    let one = |pass: &Pass, id: &str| -> Result<(u64, Arc<Part>)> {
        let mut h = DefaultHasher::new();
        (pass.object(id)?.0, &looks, &doc.objects[id].material).hash(&mut h);
        for m in std::iter::once(pass.world(id)?).chain(pass.bones(id)?) {
            m.to_cols_array().map(f64::to_bits).hash(&mut h);
        }
        let key = h.finish();
        Ok((key, old.get(&key).cloned().map_or_else(|| part(pass, id).map(Arc::new), Ok)?))
    };
    let run = |ids: &[&String]| {
        let Ok(pass) = ev.pass(doc) else { return vec![] };
        ids.iter().filter_map(|id| one(&pass, id).ok()).collect::<Vec<_>>()
    };
    let size = ids.len().div_ceil(16).max(8);
    let all = if ids.len() <= size { run(&ids) } else { ids.par_chunks(size).flat_map_iter(run).collect() };
    known.lock().unwrap().extend(all.iter().cloned());
    all.into_iter().map(|a| a.1).collect()
}

/// Corners on the picture: x, y, nearness and brightness. Nearness grows towards the camera and is linear on the picture.
type Corner = [f32; 4];

struct Flat<'a> {
    at: [Corner; 3],
    of: &'a Tri,
    part: u32,
}

#[derive(Clone, Copy)]
struct Pixel {
    near: f32,
    light: f32,
    /// Position of the triangle in the list, plus one; 0 is the background.
    id: u32,
}

/// Rows `from..` of a picture.
fn fill(flats: &[Flat], w: usize, from: usize, rows: &mut [Pixel]) {
    let to = from + rows.len() / w;
    for (i, f) in flats.iter().enumerate() {
        let [a, b, c] = f.at;
        let (lo, hi) = (a[1].min(b[1]).min(c[1]), a[1].max(b[1]).max(c[1]));
        let first = (lo - 0.5).ceil().max(from as f32) as usize;
        let last = (hi - 0.5).floor().min(to as f32 - 1.0);
        if last < first as f32 {
            continue;
        }
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let slope = |k: usize| {
            let (p, q) = (b[k] - a[k], c[k] - a[k]);
            ((p * (c[1] - a[1]) - q * (b[1] - a[1])) / area, (q * (b[0] - a[0]) - p * (c[0] - a[0])) / area)
        };
        let (near, light) = (slope(2), slope(3));
        for y in first..=last as usize {
            let v = y as f32 + 0.5;
            // Where the outline crosses the middle of this row.
            let (mut left, mut right) = (f32::MAX, f32::MIN);
            for (p, q) in [(a, b), (b, c), (c, a)] {
                if (p[1] <= v) != (q[1] <= v) {
                    let x = p[0] + (v - p[1]) * (q[0] - p[0]) / (q[1] - p[1]);
                    (left, right) = (left.min(x), right.max(x));
                }
            }
            let (x0, x1) = ((left - 0.5).ceil().max(0.0) as usize, (right + 0.5).floor().clamp(0.0, w as f32) as usize);
            if x0 >= x1 {
                continue;
            }
            let at = |k: usize, s: (f32, f32)| a[k] + s.0 * (x0 as f32 + 0.5 - a[0]) + s.1 * (v - a[1]);
            let (mut n, mut l) = (at(2, near), at(3, light));
            for (x, p) in rows[(y - from) * w..][x0..x1].iter_mut().enumerate() {
                if n > p.near && !(f.of.glass && (x + x0 + y) & 1 == 1) {
                    *p = Pixel { near: n, light: l, id: i as u32 + 1 };
                }
                n += near.0;
                l += light.0;
            }
        }
    }
}

const PAPER: [u8; 3] = [233, 236, 240];

fn view<'a>(parts: &'a [Arc<Part>], camera: &Camera, w: usize, h: usize, bounds: (Vec3, Vec3), out: &mut [[u8; 3]]) {
    let m: Mat4 = camera.view_proj(w as u32, h as u32, Some(bounds));
    let flat = camera.ortho.is_some();
    // Nothing closer than this is drawn.
    let limit = (Vec3::from(camera.eye).distance(camera.target.into()) * 0.01).max(1e-6);
    let place = |(p, light): (Vec4, f32)| -> Corner {
        let (x, y, near) = if flat { (p.x, p.y, -p.z) } else { (p.x / p.w, p.y / p.w, 1.0 / p.w) };
        [(x + 1.0) * 0.5 * w as f32, (1.0 - y) * 0.5 * h as f32, near, light]
    };
    let project = |(n, part): (usize, &'a Part)| -> Vec<Flat<'a>> {
        let seen: Vec<Vec4> = part.points.iter().map(|p| m * p.extend(1.0)).collect();
        let mut out = Vec::with_capacity(part.tris.len());
        for t in &part.tris {
            let mut p = [0, 1, 2].map(|k| (seen[t.v[k] as usize], t.light[k]));
            let mut add = |at: [Corner; 3]| {
                let [a, b, c] = at;
                let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                // Most triangles of a large scene lie between the middles of the pixels.
                let missed = |k: usize, end: usize| {
                    let (lo, hi) = (a[k].min(b[k]).min(c[k]), a[k].max(b[k]).max(c[k]));
                    (lo - 0.5).ceil().max(0.0) > (hi - 0.5).floor().min(end as f32 - 1.0)
                };
                // Rows count downwards, so the front of a face runs the other way round.
                if area != 0.0 && !(t.closed && area > 0.0) && !missed(1, h) && !missed(0, w) {
                    out.push(Flat { at, of: t, part: n as u32 });
                }
            };
            let behind = p.iter().filter(|p| !flat && p.0.w < limit).count();
            if behind == 0 {
                add(p.map(place));
            } else if behind < 3 {
                // Cut off what is behind the camera: a triangle or a quad remains.
                while !(p[0].0.w >= limit && p[2].0.w < limit) {
                    p.rotate_left(1);
                }
                let cut = |a: (Vec4, f32), b: (Vec4, f32)| {
                    let t = (limit - a.0.w) / (b.0.w - a.0.w);
                    (a.0.lerp(b.0, t), a.1 + (b.1 - a.1) * t)
                };
                if behind == 2 {
                    add([p[0], cut(p[0], p[1]), cut(p[0], p[2])].map(place));
                } else {
                    let (x, y) = (cut(p[1], p[2]), cut(p[0], p[2]));
                    add([p[0], p[1], x].map(place));
                    add([p[0], x, y].map(place));
                }
            }
        }
        out
    };
    let flats: Vec<Flat> = parts.par_iter().enumerate().with_min_len(4).flat_map_iter(|(n, p)| project((n, &**p))).collect();
    let mut pixels = vec![Pixel { near: f32::NEG_INFINITY, light: 0.0, id: 0 }; w * h];
    let band = if flats.len() < 500 { h } else { h.div_ceil(4) };
    pixels.par_chunks_mut(band * w).enumerate().for_each(|(i, rows)| fill(&flats, w, i * band, rows));

    let depth = |p: &Pixel| if flat { -p.near } else { 1.0 / p.near };
    // How much further away the next pixel may be before it is another thing behind this one.
    let line = |p: &Pixel, q: &Pixel| {
        if p.id == q.id {
            return false;
        }
        if p.id == 0 || q.id == 0 {
            return true;
        }
        let (a, b) = (&flats[p.id as usize - 1], &flats[q.id as usize - 1]);
        let (x, y) = (depth(p), depth(q));
        a.part != b.part || a.of.normal.dot(b.of.normal) < 0.82 || (x - y).abs() > if flat { 0.0005 } else { 0.04 * x.min(y) }
    };
    out.par_chunks_mut(w).enumerate().with_min_len(32).for_each(|(y, row)| {
        let below = if y + 1 < h { (y + 1) * w } else { y * w };
        let (here, below) = (&pixels[y * w..][..w], &pixels[below..][..w]);
        for (x, out) in row.iter_mut().enumerate() {
            let p = &here[x];
            let edge = x + 1 < w && line(p, &here[x + 1]) || line(p, &below[x]);
            *out = match p.id {
                0 if edge => [90; 3],
                0 => PAPER,
                id => flats[id as usize - 1].of.color.map(|c| (c * if edge { p.light * 0.4 } else { p.light }).clamp(0.0, 255.0) as u8),
            };
        }
    });
}

/// One picture (RGB) per camera.
pub fn draw(parts: &[Arc<Part>], cameras: &[Camera], w: u32, h: u32, bounds: (Vec3, Vec3)) -> Vec<Vec<[u8; 3]>> {
    cameras.par_iter().map(|c| {
        let mut out = vec![PAPER; (w * h) as usize];
        view(parts, c, w as usize, h as usize, bounds, &mut out);
        out
    }).collect()
}
