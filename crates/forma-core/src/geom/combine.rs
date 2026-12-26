use super::modify::{components, outline_edges};
use super::*;
use crate::doc::euler;
use crate::mesh::{Face, Tagger};
use crate::op::{BoolMode, V2};
use crate::select::Select;
use glam::{DAffine3, DMat3, DQuat};
use manifold_rust::linalg::Vec3;
use rayon::prelude::*;
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{BooleanEngine, Error, MeshGL64, OpType, WindingRule};

struct Solid {
    solid: Manifold,
    id: u32,
}

/// `face_id` says which triangles belong together on the way back.
fn import(m: &Mesh, index: usize, face_id: impl Fn(usize) -> usize) -> Result<Solid> {
    let mut welded;
    let mut m = m;
    if !m.clean && !m.is_closed() {
        welded = m.clone();
        let size = m.bounds().map_or(1.0, |(a, b)| (b - a).length());
        welded.weld(size * 1e-7);
        m = &welded;
        if !m.is_closed() {
            bail!("input {index} is not a closed solid; add a repair node (or solidify an open surface) before it");
        }
    }
    let id = Manifold::reserve_ids(1);
    let mut gl = MeshGL64 { num_prop: 3, run_original_id: vec![id], ..Default::default() };
    gl.vert_properties = m.pos.iter().flat_map(|p| p.to_array()).collect();
    let tris = m.triangles();
    gl.tri_verts.reserve(tris.len() * 3);
    gl.face_id.reserve(tris.len());
    for (t, f) in tris {
        gl.tri_verts.extend(t.map(u64::from));
        gl.face_id.push(face_id(f as usize) as u64);
    }
    let mut solid = Manifold::from_mesh_gl64(&gl);
    if solid.status() != Error::NoError {
        solid = Manifold::from_mesh_gl64_robust(&gl);
    }
    if solid.status() != Error::NoError {
        bail!("input {index} is not a valid solid ({}); add a repair node before it", solid.status());
    }
    Ok(Solid { solid, id })
}

/// The mesh as a solid, for exact queries; errors unless it is closed and manifold.
pub fn to_manifold(m: &Mesh) -> Result<Manifold> {
    m.check()?;
    Ok(import(m, 0, |f| f)?.solid)
}

/// Turns triangle groups back into n-gons where a group's outline is one planar simple loop.
fn polygons(pos: Vec<DVec3>, mut tris: Vec<([u32; 3], usize)>, attrs: &[Arc<Attr>]) -> Mesh {
    tris.sort_by_key(|t| t.1);
    let mut m = Mesh { pos, ..Default::default() };
    m.faces.reserve(tris.len());
    for (t, group) in &tris {
        m.face(t, &attrs[*group]);
    }
    let size = m.bounds().map_or(1.0, |(a, b)| (b - a).length());
    let ends: Vec<usize> = (1..=tris.len()).filter(|&i| i == tris.len() || tris[i].1 != tris[i - 1].1).collect();
    let merge = |(k, &end): (usize, &usize)| -> Vec<Face> {
        let start = if k == 0 { 0 } else { ends[k - 1] };
        if end - start == 1 {
            return vec![m.faces[start].clone()];
        }
        let list: Vec<u32> = (start as u32..end as u32).collect();
        let mut out = vec![];
        for part in components(&m, &list, |_, _| true) {
            let edges: Vec<(u32, u32)> = outline_edges(&m, &part).iter().map(|e| (e.0, e.1)).collect();
            let mut l = loops(&edges);
            if part.len() > 1 && l.len() == 1 && l[0].len() == edges.len() {
                let face = Face { v: l.remove(0).into(), attr: attrs[tris[start].1].clone() };
                let (c, n) = (m.center(&face), m.normal(&face));
                if face.v.iter().all(|&v| (m.pos[v as usize] - c).dot(n).abs() <= 1e-7 * size) {
                    out.push(face);
                    continue;
                }
            }
            out.extend(part.iter().map(|&f| m.faces[f as usize].clone()));
        }
        out
    };
    let faces: Vec<Vec<Face>> = ends.par_iter().enumerate().with_min_len(256).map(merge).collect();
    m.faces = faces.concat();
    m.clean();
    m
}

type Parts = (Vec<DVec3>, Vec<([u32; 3], u32, usize)>);

/// Positions and triangles tagged with (original id, face id).
fn export(solid: &Manifold) -> Parts {
    let out = solid.get_mesh_gl64(-1);
    let stride = out.num_prop as usize;
    let pos = out.vert_properties.chunks(stride).map(|p| DVec3::new(p[0], p[1], p[2])).collect();
    let mut remap: Vec<u32> = (0..(out.vert_properties.len() / stride) as u32).collect();
    for (&from, &to) in out.merge_from_vert.iter().zip(&out.merge_to_vert) {
        remap[from as usize] = to as u32;
    }
    let mut tris = vec![];
    let mut run = 0;
    for (i, t) in out.tri_verts.chunks(3).enumerate() {
        while run + 1 < out.run_original_id.len() && out.run_index.get(run + 1).is_some_and(|&s| i as u64 * 3 >= s) {
            run += 1;
        }
        let id = out.run_original_id.get(run).copied().unwrap_or(0);
        let face = out.face_id.get(i).copied().unwrap_or(0) as usize;
        tris.push(([0, 1, 2].map(|k| remap[t[k] as usize]), id, face));
    }
    (pos, tris)
}

/// `names` are the steps that brought each input; a chain of cuts is made in one go and keeps their tags.
pub fn boolean(names: &[&str], inputs: &[Arc<Mesh>], mode: BoolMode) -> Result<Mesh> {
    cap(inputs.iter().map(|m| m.faces.len()).sum::<usize>() as f64)?;
    let solids: Vec<Solid> = inputs.par_iter().enumerate().map(|(i, m)| import(m, i, |f| f)).collect::<Result<_>>()?;
    let op = match mode {
        BoolMode::Union => OpType::Add,
        BoolMode::Difference => OpType::Subtract,
        BoolMode::Intersection => OpType::Intersect,
    };
    // Solids that are known not to cross themselves go straight to the fast engine. `Auto` would prove it with
    // exact arithmetic again before every single cut, which takes far longer than the cut.
    let clean = |m: &Arc<Mesh>| m.clean || contact::apart_from_itself(m);
    let clean = inputs.iter().all(clean);
    let engine = if clean { BooleanEngine::Exact } else { BooleanEngine::Auto };
    let mut result = solids[0].solid.clone();
    // A union of one input fuses its overlapping shells.
    if solids.len() == 1 {
        result = result.rebuild_solid(WindingRule::Positive);
        if result.status() != Error::NoError {
            bail!("union failed ({}); add a repair node before it", result.status());
        }
    }
    // Tools that keep clear of each other act as one: a hundred holes for the price of one cut.
    let apart = clean && mode != BoolMode::Intersection && solids.len() > 2
        && contact::boxes_apart(inputs[1..].iter().filter_map(|m| m.bounds()).collect());
    let together = apart.then(|| Manifold::compose(&solids[1..].iter().map(|s| s.solid.clone()).collect::<Vec<_>>()));
    let tools: Vec<&Manifold> = together.as_ref().map_or_else(|| solids[1..].iter().map(|s| &s.solid).collect(), |t| vec![t]);
    for (i, s) in tools.into_iter().enumerate().map(|(i, s)| (i + 1, s)) {
        result = result.boolean_with_engine(s, op, engine);
        if result.status() != Error::NoError {
            bail!("boolean failed at input {i} ({}); add a repair node before it", result.status());
        }
    }
    if result.is_empty() {
        bail!("the boolean result is empty: the inputs do not overlap that way");
    }
    cap(result.num_tri() as f64)?;
    let (pos, tris) = export(&result);
    // Group = position of the source face in the concatenation of all inputs.
    let tags: Vec<String> = names.iter().map(|n| format!("{n}.cut")).collect();
    let mut base = vec![0];
    let mut attrs = vec![];
    let mut cut = Tagger::default();
    for (i, m) in inputs.iter().enumerate() {
        for f in &m.faces {
            attrs.push(if i > 0 && mode == BoolMode::Difference {
                cut.add(&f.attr, &tags[i])
            } else {
                f.attr.clone()
            });
        }
        base.push(attrs.len());
    }
    let tris = tris
        .into_iter()
        .map(|(t, id, face)| {
            let input = solids.iter().position(|s| s.id == id).unwrap_or(0);
            (t, (base[input] + face).min(attrs.len() - 1))
        })
        .collect();
    let mut m = polygons(pos, tris, &attrs);
    m.clean = clean;
    if !m.is_closed() {
        bail!("the boolean produced an open mesh; move the inputs slightly so faces do not barely touch");
    }
    Ok(m)
}

pub fn simplify(input: &Mesh, tolerance: f64) -> Result<Mesh> {
    positive(tolerance, "tolerance")?;
    // Faces with the same attributes share an id, so edges between them may collapse.
    let mut seen: HashMap<Attr, usize> = HashMap::new();
    let mut known: FxMap<usize, usize> = FxMap::default();
    let mut attrs = vec![];
    let ids: Vec<usize> = input
        .faces
        .iter()
        .map(|f| {
            *known.entry(Arc::as_ptr(&f.attr) as usize).or_insert_with(|| {
                *seen.entry((*f.attr).clone()).or_insert_with(|| {
                    attrs.push(f.attr.clone());
                    attrs.len() - 1
                })
            })
        })
        .collect();
    let s = import(input, 0, |f| ids[f])?;
    let result = s.solid.simplify(tolerance);
    if result.status() != Error::NoError || result.is_empty() {
        bail!("simplify left nothing; use a smaller tolerance");
    }
    let (pos, tris) = export(&result);
    let tris = tris.into_iter().map(|(t, _, face)| (t, face.min(attrs.len() - 1))).collect();
    Ok(polygons(pos, tris, &attrs))
}

pub fn hull(node: &str, points: &[V3]) -> Result<Mesh> {
    if points.len() > 200_000 {
        bail!("hull takes at most 200000 points");
    }
    let mut p = vec![];
    for &q in points {
        let q = vec3(q, "points")?;
        p.push(Vec3::new(q.x, q.y, q.z));
    }
    let flat = || anyhow::anyhow!("hull needs at least 4 points that are not all in one plane");
    if p.len() < 4 {
        return Err(flat());
    }
    let solid = Manifold::hull(&p);
    if solid.status() != Error::NoError || solid.is_empty() || solid.volume() <= 0.0 {
        return Err(flat());
    }
    cap(solid.num_tri() as f64)?;
    let (pos, tris) = export(&solid);
    let mut m = Mesh { pos, ..Default::default() };
    let attr = tag(node, "surface");
    for (t, _, _) in &tris {
        m.face(*t, &attr);
    }
    // Coplanar neighbours of a seed triangle form one group.
    let size = m.bounds().map_or(1.0, |(a, b)| (b - a).length());
    let all: Vec<u32> = (0..tris.len() as u32).collect();
    let normals: Vec<DVec3> = m.faces.iter().map(|f| m.normal(f)).collect();
    let groups = components(&m, &all, |seed, other| {
        let n = normals[seed as usize];
        let o = m.pos[m.faces[seed as usize].v[0] as usize];
        normals[other as usize].dot(n) > 0.9999
            && m.faces[other as usize].v.iter().all(|&v| (m.pos[v as usize] - o).dot(n).abs() <= 1e-9 * size)
    });
    let mut grouped = vec![];
    for (g, list) in groups.iter().enumerate() {
        grouped.extend(list.iter().map(|&f| (tris[f as usize].0, g)));
    }
    Ok(polygons(m.pos, grouped, &vec![attr; groups.len()]))
}

fn copies(input: &Mesh, count: u32) -> Result<usize> {
    let n = at_least(count, 1, "count")?;
    cap(n as f64 * input.faces.len().max(1) as f64)?;
    Ok(n)
}

pub fn array(input: &Mesh, count: u32, offset: V3, rotate: V3, scale: f64) -> Result<Mesh> {
    let offset = vec3(offset, "offset")?;
    let rotate = vec3(rotate, "rotate")?;
    positive(scale, "scale")?;
    let step = DAffine3::from_scale_rotation_translation(DVec3::splat(scale), euler(rotate), offset);
    let plain = rotate == DVec3::ZERO && scale == 1.0;
    let mut power = DAffine3::IDENTITY;
    let mut m = Mesh::default();
    for i in 0..copies(input, count)? {
        let at = if plain { DAffine3::from_translation(offset * i as f64) } else { power };
        let base = m.pos.len();
        m.append(input);
        m.pos[base..].iter_mut().for_each(|p| *p = at.transform_point3(*p));
        power = step * power;
    }
    Ok(kept_apart(m, input, count as usize))
}

/// Notes that copies of a clean solid do not meet, if their boxes prove it.
fn kept_apart(mut m: Mesh, input: &Mesh, count: usize) -> Mesh {
    let n = input.pos.len();
    m.clean = input.clean && n > 0 && m.pos.len() == n * count && {
        let bounds = |p: &[DVec3]| p.iter().fold((DVec3::MAX, DVec3::MIN), |(a, b), &p| (a.min(p), b.max(p)));
        contact::boxes_apart(m.pos.chunks(n).map(bounds).collect())
    };
    m
}

pub fn path_array(input: &Mesh, path: &[V3], count: u32, smooth: u32, closed: bool, align: bool) -> Result<Mesh> {
    let mut pts = vec![];
    for &p in path {
        pts.push(vec3(p, "path")?);
    }
    pts.dedup_by(|a, b| a.distance(*b) < 1e-9);
    if closed && pts.len() > 1 && pts[0].distance(pts[pts.len() - 1]) < 1e-9 {
        pts.pop();
    }
    if pts.len() < 2 {
        bail!("path_array needs at least 2 distinct path points");
    }
    let smooth = at_least(smooth, 1, "smooth")?;
    let n = copies(input, count)?;
    let spans = pts.len() - usize::from(!closed);
    cap(spans as f64 * smooth as f64)?;
    let mut p = vec![];
    for i in 0..spans {
        for k in 0..smooth {
            let t = k as f64 / smooth as f64;
            p.push(if smooth == 1 { pts[i] } else { catmull_rom(&pts, i, t, closed) });
        }
    }
    p.push(if closed { pts[0] } else { pts[pts.len() - 1] });
    let mut length = vec![0.0];
    for w in p.windows(2) {
        length.push(length[length.len() - 1] + w[0].distance(w[1]));
    }
    let total = length[length.len() - 1];
    let parts = if closed { n } else { (n - 1).max(1) };
    let mut m = Mesh::default();
    for i in 0..n {
        let s = total * i as f64 / parts as f64;
        let k = length.partition_point(|&l| l <= s).clamp(1, p.len() - 1) - 1;
        let at = p[k].lerp(p[k + 1], ((s - length[k]) / (length[k + 1] - length[k]).max(1e-300)).clamp(0.0, 1.0));
        let turn = if align {
            let x = (p[k + 1] - p[k]).normalize_or_zero();
            let up = if x.z.abs() > 0.999 { DVec3::X * -x.z.signum() } else { DVec3::Z };
            let z = (up - x * up.dot(x)).normalize();
            DMat3::from_cols(x, z.cross(x), z)
        } else {
            DMat3::IDENTITY
        };
        let base = m.pos.len();
        m.append(input);
        m.pos[base..].iter_mut().for_each(|v| *v = at + turn * *v);
    }
    Ok(kept_apart(m, input, n))
}

/// Icosahedron split once (42 points, 80 triangles), tilted so no face lines up with an axis-aligned strut.
fn joint() -> (Vec<DVec3>, Vec<[u32; 3]>) {
    let t = (1.0 + 5f64.sqrt()) / 2.0;
    let q = euler(DVec3::new(7.0, 11.0, 13.0));
    let mut p: Vec<DVec3> = [
        [-1., t, 0.], [1., t, 0.], [-1., -t, 0.], [1., -t, 0.], [0., -1., t], [0., 1., t],
        [0., -1., -t], [0., 1., -t], [t, 0., -1.], [t, 0., 1.], [-t, 0., -1.], [-t, 0., 1.],
    ]
    .map(|v| q * DVec3::from(v).normalize())
    .to_vec();
    let faces: [[u32; 3]; 20] = [
        [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2],
        [10, 7, 6], [7, 1, 8], [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5],
        [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
    ];
    let mut mids: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut tris = vec![];
    for [a, b, c] in faces {
        let [ab, bc, ca] = [(a, b), (b, c), (c, a)].map(|(x, y)| {
            *mids.entry((x.min(y), x.max(y))).or_insert_with(|| {
                p.push((p[x as usize] + p[y as usize]).normalize());
                p.len() as u32 - 1
            })
        });
        tris.extend([[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
    }
    (p, tris)
}

/// A closed convex part straight from its triangles.
fn part(points: impl Iterator<Item = DVec3>, tris: &[[u32; 3]]) -> Manifold {
    let mut gl = MeshGL64 { num_prop: 3, ..Default::default() };
    points.for_each(|p| gl.vert_properties.extend(p.to_array()));
    gl.tri_verts.extend(tris.iter().flatten().map(|&i| u64::from(i)));
    Manifold::from_mesh_gl64(&gl)
}

/// Unions neighbours first, in rounds; folding the parts one by one is quadratic.
fn union_all(mut parts: Vec<(DVec3, Manifold)>, input: &Mesh) -> Manifold {
    let (lo, hi) = input.bounds().unwrap_or_default();
    let unit = (hi - lo).max_element().max(1e-12) / 1023.0;
    // Morton order: parts that are near in space end up near in the list.
    parts.sort_by_cached_key(|(c, _)| {
        let q = ((*c - lo) / unit).as_uvec3();
        (0..10).fold(0u32, |key, i| key | (q.x >> i & 1) << (3 * i) | (q.y >> i & 1) << (3 * i + 1) | (q.z >> i & 1) << (3 * i + 2))
    });
    let list: Vec<Manifold> = parts.into_iter().map(|p| p.1).collect();
    // shortcut: wasm has no threads here, so it unions on one.
    if cfg!(target_arch = "wasm32") || list.len() < 64 {
        return pairwise(&list);
    }
    // Always four chunks, so the result does not depend on the machine.
    let done: Vec<Manifold> = std::thread::scope(|s| {
        let jobs: Vec<_> = list.chunks(list.len().div_ceil(4)).map(|c| s.spawn(move || pairwise(c))).collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    pairwise(&done)
}

fn pairwise(parts: &[Manifold]) -> Manifold {
    let mut list = parts.to_vec();
    while list.len() > 1 {
        list = list.chunks(2).map(|c| if c.len() == 2 { c[0].union(&c[1]) } else { c[0].clone() }).collect();
    }
    list.pop().unwrap_or_else(Manifold::empty)
}

pub fn lattice(node: &str, input: &Mesh, select: &Select, radius: f64, sides: u32) -> Result<Mesh> {
    positive(radius, "radius")?;
    let k = at_least(sides, 3, "sides")?;
    if k > 64 {
        bail!("sides must be at most 64, got {k}");
    }
    let mut edges = select.edges(input)?;
    edges.retain(|e| input.pos[e.0 as usize].distance(input.pos[e.1 as usize]) >= 1e-6);
    if edges.is_empty() {
        bail!("lattice found no edge longer than a micrometre");
    }
    if edges.len() > 20_000 {
        bail!("lattice takes at most 20000 edges, got {}; select fewer edges or simplify first", edges.len());
    }
    let k32 = k as u32;
    let mut tris = vec![];
    for i in 0..k32 {
        let j = (i + 1) % k32;
        tris.extend([[i, j, j + k32], [i, j + k32, i + k32]]);
    }
    for i in 1..k32 - 1 {
        tris.extend([[0, i + 1, i], [k32, k32 + i, k32 + i + 1]]);
    }
    let mut parts: Vec<(DVec3, Manifold)> = vec![];
    for &(a, b) in &edges {
        let (a, b) = (input.pos[a as usize], input.pos[b as usize]);
        let dir = (b - a).normalize();
        let x = dir.any_orthonormal_vector();
        let y = dir.cross(x);
        let points = [a, b].into_iter().flat_map(|end| {
            (0..k).map(move |i| {
                let c = DVec2::from_angle(std::f64::consts::TAU * i as f64 / k as f64) * radius;
                end + x * c.x + y * c.y
            })
        });
        parts.push(((a + b) / 2.0, part(points, &tris)));
    }
    // Slightly larger than the struts, so their ends are buried instead of touching the surface.
    let (ball, ball_tris) = joint();
    let mut ends: Vec<u32> = edges.iter().flat_map(|e| [e.0, e.1]).collect();
    ends.sort_unstable();
    ends.dedup();
    for v in ends {
        let c = input.pos[v as usize];
        parts.push((c, part(ball.iter().map(|&p| c + p * radius * 1.1), &ball_tris)));
    }
    let solid = union_all(parts, input);
    if solid.status() != Error::NoError || solid.is_empty() {
        bail!("lattice failed ({}); try a different radius", solid.status());
    }
    cap(solid.num_tri() as f64)?;
    let (pos, out) = export(&solid);
    let material = input.faces[0].attr.material.clone();
    let material = input.faces.iter().all(|f| f.attr.material == material).then_some(material).flatten();
    let attr = Arc::new(Attr { tags: [format!("{node}.surface")].into(), material });
    let mut m = Mesh { pos, ..Default::default() };
    for (t, _, _) in out {
        m.face(t, &attr);
    }
    m.clean();
    if !m.is_closed() {
        bail!("lattice produced an open mesh; change the radius slightly");
    }
    Ok(m)
}

pub fn radial_array(input: &Mesh, count: u32, axis: V3, center: V3, angle: f64) -> Result<Mesh> {
    let axis = vec3(axis, "axis")?.normalize_or_zero();
    if axis == DVec3::ZERO {
        bail!("axis must not be zero");
    }
    let c = vec3(center, "center")?;
    finite(angle, "angle")?;
    let n = copies(input, count)?;
    // A full turn must not put the last copy on the first.
    let parts = if angle.abs() >= 360.0 - 1e-9 { n } else { n.saturating_sub(1).max(1) };
    let mut m = Mesh::default();
    for i in 0..n {
        let q = DQuat::from_axis_angle(axis, angle.to_radians() * i as f64 / parts as f64);
        let base = m.pos.len();
        m.append(input);
        m.pos[base..].iter_mut().for_each(|p| *p = c + q * (*p - c));
    }
    Ok(kept_apart(m, input, n))
}

fn splitmix(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

#[allow(clippy::too_many_arguments)]
pub fn scatter(
    surface: &Mesh,
    instance: &Mesh,
    select: &Select,
    count: u32,
    seed: u32,
    scale: V2,
    align: bool,
) -> Result<Mesh> {
    let (lo, hi) = (positive(scale[0], "scale")?, positive(scale[1], "scale")?);
    let n = copies(instance, count)?;
    let mut tris = vec![];
    let mut total = 0.0;
    for f in select.faces(surface)? {
        let face = &surface.faces[f as usize];
        for t in surface.triangulate(face) {
            let [a, b, c] = t.map(|i| surface.pos[i as usize]);
            let cross = (b - a).cross(c - a);
            if cross.length() > 0.0 {
                total += cross.length();
                tris.push((total, [a, b, c], cross.normalize()));
            }
        }
    }
    if tris.is_empty() {
        bail!("the surface to scatter on has no area");
    }
    let mut rng = seed as u64;
    let mut m = Mesh::default();
    for _ in 0..n {
        let at = splitmix(&mut rng) * total;
        let (_, [a, b, c], normal) = tris[tris.partition_point(|t| t.0 < at).min(tris.len() - 1)];
        let (r, s) = (splitmix(&mut rng).sqrt(), splitmix(&mut rng));
        let point = a * (1.0 - r) + b * (r * (1.0 - s)) + c * (r * s);
        let mut q = euler(DVec3::Z * splitmix(&mut rng) * 360.0);
        if align {
            q = DQuat::from_rotation_arc(DVec3::Z, normal) * q;
        }
        let size = lo + (hi - lo) * splitmix(&mut rng);
        let base = m.pos.len();
        m.append(instance);
        m.pos[base..].iter_mut().for_each(|p| *p = point + q * (*p * size));
    }
    Ok(kept_apart(m, instance, n))
}

pub fn join(inputs: &[Arc<Mesh>]) -> Result<Mesh> {
    cap(inputs.iter().map(|m| m.faces.len()).sum::<usize>() as f64)?;
    let mut m = Mesh::default();
    inputs.iter().for_each(|i| m.append(i));
    m.clean = inputs.iter().all(|i| i.clean) && contact::boxes_apart(inputs.iter().filter_map(|i| i.bounds()).collect());
    Ok(m)
}
