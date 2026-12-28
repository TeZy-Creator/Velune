//! Geometry engine: one function per `Op`, all deterministic and panic-free on user input.
mod bevel;
mod combine;
mod contact;
mod cross;
mod drill;
mod generate;
mod modify;
mod organic;
mod remesh;
mod text;
#[cfg(test)]
mod tests;

pub use combine::{boolean, to_manifold};
pub use contact::apart_from_itself;
pub(crate) use organic::surface_nets;
use crate::mesh::{Attr, Mesh};
use crate::op::{Op, V3};
use crate::select::Select;
use anyhow::{Result, bail};
use glam::{DVec2, DVec3};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const MAX_FACES: usize = 2_000_000;

/// Small fixed-seed hasher for the hot loops; std's SipHash dominates them otherwise.
#[derive(Default)]
struct Fx(u64);

impl std::hash::Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0.rotate_left(26)
    }
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_u64(b.into()));
    }
    fn write_u32(&mut self, x: u32) {
        self.write_u64(x.into());
    }
    fn write_usize(&mut self, x: usize) {
        self.write_u64(x as u64);
    }
    fn write_u64(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type FxMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<Fx>>;

/// `Select::verts`, without its set-building when the selection is everything.
pub(crate) fn verts(select: &Select, m: &Mesh) -> Result<Vec<u32>> {
    let Select { tag, side, normal, angle: _, material, faces, edges, verts, within, sharper_than, along, rim, invert } =
        select;
    let everything = !(*rim || *invert)
        && tag.is_none()
        && side.is_none()
        && normal.is_none()
        && material.is_none()
        && faces.is_none()
        && edges.is_none()
        && verts.is_none()
        && within.is_none()
        && sharper_than.is_none()
        && along.is_none();
    if everything && !m.faces.is_empty() {
        let mut used = vec![false; m.pos.len()];
        m.faces.iter().flat_map(|f| &f.v).for_each(|&v| used[v as usize] = true);
        return Ok((0..m.pos.len() as u32).filter(|&v| used[v as usize]).collect());
    }
    select.verts(m)
}

pub fn run(op: &Op, node: &str, inputs: &[Arc<Mesh>]) -> Result<Mesh> {
    let (min, max) = op.arity();
    if inputs.len() < min || inputs.len() > max {
        bail!("this op takes {min}{} input(s), got {}", if max == min { "" } else { " or more" }, inputs.len());
    }
    for (i, m) in inputs.iter().enumerate() {
        m.check()?;
        if m.faces.len() > MAX_FACES {
            bail!("input {i} has more than {MAX_FACES} faces; simplify it first");
        }
    }
    // Text that has not appeared yet has no faces to work on.
    if !inputs.is_empty() && inputs.iter().all(|m| m.pos.is_empty()) {
        return Ok(Mesh::default());
    }
    let mut m = match op {
        Op::Box { size, segments } => generate::cuboid(node, *size, *segments)?,
        Op::Sphere { radius, segments, rings } => generate::sphere(node, *radius, *segments, *rings)?,
        Op::Cylinder { radius, height, top_radius, segments } => {
            generate::cylinder(node, *radius, *height, *top_radius, *segments)?
        }
        Op::Torus { radius, tube, segments, tube_segments } => {
            generate::torus(node, *radius, *tube, *segments, *tube_segments)?
        }
        Op::Plane { size, segments } => generate::plane(node, *size, *segments)?,
        Op::ExtrudeProfile { points, holes, height, twist, taper, segments } => {
            generate::extrude_profile(node, points, holes, *height, *twist, *taper, *segments)?
        }
        Op::Revolve { points, angle, segments, closed } => generate::revolve(node, points, *angle, *segments, *closed)?,
        Op::Sweep { path, radius, profile, scales, smooth, closed, segments } => {
            generate::sweep(node, path, *radius, profile.as_deref(), scales, *smooth, *closed, *segments)?
        }
        Op::Loft { sections, smooth } => generate::loft(node, sections, *smooth)?,
        Op::Mesh { positions, faces, tags, materials } => generate::raw(node, positions, faces, tags, materials)?,
        Op::Text { text, size, depth, spacing, reveal } => text::text(node, text, *size, *depth, *spacing, *reveal)?,
        Op::Helix { radius, pitch, turns, tube, top_radius, segments, tube_segments } => {
            generate::helix(node, *radius, *pitch, *turns, *tube, *top_radius, *segments, *tube_segments)?
        }
        Op::Hull { points } => combine::hull(node, points)?,
        Op::Blob { shapes, blend, resolution } => organic::blob(node, shapes, *blend, *resolution)?,
        Op::Terrain { size, height, feature, segments, octaves, ridged, seed, base } => {
            organic::terrain(node, *size, *height, *feature, *segments, *octaves, *ridged, *seed, *base)?
        }
        Op::Object { .. } | Op::Stored { .. } => bail!("object and stored geometry are resolved by the evaluator"),
        Op::Transform { select, translate, rotate, scale, pivot } => {
            modify::transform(&inputs[0], select, *translate, *rotate, *scale, *pivot)?
        }
        Op::Extrude { select, distance, direction, individual, taper } => {
            modify::extrude(node, &inputs[0], select, *distance, *direction, *individual, *taper)?
        }
        Op::Inset { select, width, depth } => modify::inset(node, &inputs[0], select, *width, *depth)?,
        Op::Bevel { select, width, segments } => bevel::bevel(node, &inputs[0], select, *width, *segments)?,
        Op::Subdivide { levels, smooth, crease } => modify::subdivide(&inputs[0], *levels, *smooth, crease.as_ref())?,
        Op::Cut { origin, normal, keep } => modify::cut(node, &inputs[0], *origin, *normal, *keep)?,
        Op::Delete { select } => modify::delete(&inputs[0], select)?,
        Op::Bridge { from, to } => modify::bridge(node, &inputs[0], from, to)?,
        Op::Solidify { thickness } => modify::solidify(node, &inputs[0], *thickness)?,
        Op::Mirror { axis, offset, merge } => modify::mirror(&inputs[0], *axis, *offset, *merge)?,
        Op::Array { count, offset, rotate, scale } => combine::array(&inputs[0], *count, *offset, *rotate, *scale)?,
        Op::PathArray { path, count, smooth, closed, align } => {
            combine::path_array(&inputs[0], path, *count, *smooth, *closed, *align)?
        }
        Op::Lattice { select, radius, sides } => combine::lattice(node, &inputs[0], select, *radius, *sides)?,
        Op::Remesh { size } => remesh::remesh(node, &inputs[0], *size)?,
        Op::RadialArray { count, axis, center, angle } => {
            combine::radial_array(&inputs[0], *count, *axis, *center, *angle)?
        }
        Op::Scatter { select, count, seed, scale, align } => {
            combine::scatter(&inputs[0], &inputs[1], select, *count, *seed, *scale, *align)?
        }
        Op::Smooth { select, iterations, strength } => organic::smooth(&inputs[0], select, *iterations, *strength)?,
        Op::Displace { select, strength, feature, octaves, seed } => {
            organic::displace(&inputs[0], select, *strength, *feature, *octaves, *seed)?
        }
        Op::Deform { kind, axis, amount } => organic::deform(&inputs[0], *kind, *axis, *amount)?,
        Op::Sculpt { strokes } => organic::sculpt(&inputs[0], strokes)?,
        Op::Simplify { tolerance } => combine::simplify(&inputs[0], *tolerance)?,
        Op::Repair { weld, fill_holes } => modify::repair(node, &inputs[0], *weld, *fill_holes)?,
        Op::Triangulate {} => modify::triangulate(&inputs[0])?,
        Op::Tag { select, name } => modify::tag(node, &inputs[0], select, name)?,
        Op::Paint { select, material } => modify::paint(&inputs[0], select, material)?,
        Op::Boolean { mode } => combine::boolean(&vec![node; inputs.len()], inputs, *mode)?,
        Op::Join {} => combine::join(inputs)?,
    };
    cap(m.faces.len() as f64)?;
    m.check()?;
    // What is known about the surface. Everything not named here may have broken it.
    let kept = inputs.iter().all(|i| i.clean) && !inputs.is_empty();
    m.clean = match op {
        Op::Box { .. } | Op::Sphere { .. } | Op::Cylinder { .. } | Op::Hull { .. } => true,
        Op::Torus { radius, tube, .. } => tube < radius,
        Op::Tag { .. } | Op::Paint { .. } | Op::Triangulate {} => kept,
        Op::Transform { select, scale, .. } => kept && *select == Select::default() && scale.iter().all(|s| s.abs() > 1e-6),
        // These know themselves: copies that keep apart, booleans of clean solids.
        Op::Array { .. } | Op::PathArray { .. } | Op::RadialArray { .. } | Op::Scatter { .. } | Op::Join {} | Op::Boolean { .. } => m.clean,
        _ => false,
    };
    Ok(m)
}

/// Sets the material on faces that have none.
pub fn default_material(mesh: &mut Mesh, material: &Option<String>) {
    if material.is_none() {
        return;
    }
    let mut memo: HashMap<*const Attr, (Arc<Attr>, Arc<Attr>)> = HashMap::new();
    for f in &mut mesh.faces {
        if f.attr.material.is_none() {
            // The source Arc is stored too: it keeps the pointer key valid.
            let (_, new) = memo.entry(Arc::as_ptr(&f.attr)).or_insert_with(|| {
                let a = Attr { material: material.clone(), ..(*f.attr).clone() };
                (f.attr.clone(), Arc::new(a))
            });
            f.attr = new.clone();
        }
    }
}

/// Refuses oversized output; call before allocating.
fn cap(faces: f64) -> Result<()> {
    if faces.is_nan() || faces > MAX_FACES as f64 {
        bail!("this would create about {faces:.0} faces (limit {MAX_FACES}); lower segments, levels, count or resolution");
    }
    Ok(())
}

fn positive(x: f64, name: &str) -> Result<f64> {
    if !(x.is_finite() && x > 0.0 && x <= 1e9) {
        bail!("{name} must be a positive number (at most 1e9), got {x}");
    }
    Ok(x)
}

fn finite(x: f64, name: &str) -> Result<f64> {
    if !(x.is_finite() && x.abs() <= 1e9) {
        bail!("{name} must be a finite number (at most 1e9 in size), got {x}");
    }
    Ok(x)
}

fn vec3(v: V3, name: &str) -> Result<DVec3> {
    for x in v {
        finite(x, name)?;
    }
    Ok(v.into())
}

fn at_least(x: u32, min: u32, name: &str) -> Result<usize> {
    if x < min {
        bail!("{name} must be at least {min}, got {x}");
    }
    cap(x as f64)?;
    Ok(x as usize)
}

fn tag(node: &str, name: &str) -> Arc<Attr> {
    Mesh::tag_attr(format!("{node}.{name}"))
}

/// Attributes for newly created faces: the source's material and only the new tag.
#[derive(Default)]
struct Fresh(BTreeMap<(Option<String>, String), Arc<Attr>>);

impl Fresh {
    fn get(&mut self, node: &str, name: &str, src: &Attr) -> Arc<Attr> {
        let key = (src.material.clone(), format!("{node}.{name}"));
        self.0
            .entry(key)
            .or_insert_with_key(|(m, t)| Arc::new(Attr { tags: [t.clone()].into(), material: m.clone() }))
            .clone()
    }
}

/// Chains directed edges into simple loops (split where a vertex repeats); open chains are dropped.
fn loops(edges: &[(u32, u32)]) -> Vec<Vec<u32>> {
    let mut next: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, e) in edges.iter().enumerate().rev() {
        next.entry(e.0).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    let mut out = vec![];
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        let mut path = vec![edges[start].0];
        let mut at: HashMap<u32, usize> = [(edges[start].0, 0)].into();
        let mut e = Some(start);
        while let Some(i) = e {
            used[i] = true;
            let to = edges[i].1;
            if let Some(&k) = at.get(&to) {
                out.push(path[k..].to_vec());
                for v in path.drain(k + 1..) {
                    at.remove(&v);
                }
            } else {
                at.insert(to, path.len());
                path.push(to);
            }
            let list = next.get_mut(&to);
            e = list.and_then(|l| {
                while let Some(j) = l.pop() {
                    if !used[j] {
                        return Some(j);
                    }
                }
                None
            });
        }
    }
    out
}

/// Quads joining two rings of equal length; CCW ring order about the r0->r1 direction faces outward.
fn skin(m: &mut Mesh, r0: &[u32], r1: &[u32], attr: &Arc<Attr>) {
    for k in 0..r0.len() {
        let j = (k + 1) % r0.len();
        m.face([r0[k], r0[j], r1[j], r1[k]], attr);
    }
}

fn signed_area(p: &[DVec2]) -> f64 {
    (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f64>() / 2.0
}

fn catmull_rom(p: &[DVec3], i: usize, t: f64, closed: bool) -> DVec3 {
    let n = p.len() as isize;
    let at = |k: isize| {
        if closed {
            p[k.rem_euclid(n) as usize]
        } else if k < 0 {
            2.0 * p[0] - p[1]
        } else if k >= n {
            2.0 * p[p.len() - 1] - p[p.len() - 2]
        } else {
            p[k as usize]
        }
    };
    let i = i as isize;
    let [a, b, c, d] = [at(i - 1), at(i), at(i + 1), at(i + 2)];
    0.5 * (2.0 * b
        + (c - a) * t
        + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
        + (3.0 * b - a - 3.0 * c + d) * t * t * t)
}
