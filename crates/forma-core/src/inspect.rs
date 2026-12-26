//! Facts about the scene, for agents that cannot see and people who want numbers.
use crate::doc::{Anchor, Kind};
use crate::eval::{Pass, nodes};
use crate::geom;
use crate::mesh::{Mesh, edge, ring};
use crate::select::Select;
use anyhow::Result;
use glam::{DAffine3, DVec3};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Above this many triangles the exact, slower checks are skipped (and reported as skipped).
const EXACT_LIMIT: usize = 60_000;

fn round(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return 0.0;
    }
    // Five significant digits, but never coarser than a tenth of a millimetre.
    let k = 10f64.powi((4 - x.abs().log10().floor() as i32).clamp(4, 9));
    (x * k).round() / k + 0.0
}

fn vec(v: DVec3) -> Value {
    json!(v.to_array().map(round))
}

/// World bounds of a mesh object, or of everything below a group.
pub fn world_bounds(pass: &Pass, id: &str) -> Result<Option<(DVec3, DVec3)>> {
    match &pass.doc.object(id)?.kind {
        Kind::Mesh { .. } => bounds(pass, id),
        Kind::Group => {
            let mut out = None;
            for c in pass.doc.subtree(id) {
                if matches!(pass.doc.object(&c)?.kind, Kind::Mesh { .. }) {
                    out = out.into_iter().chain(bounds(pass, &c)?).reduce(join);
                }
            }
            Ok(out)
        }
        _ => Ok(None),
    }
}

fn bounds(pass: &Pass, id: &str) -> Result<Option<(DVec3, DVec3)>> {
    if pass.doc.object(id)?.rig.is_empty() {
        return pass.extent(id, pass.world(id)?);
    }
    Ok(pass.posed(id)?.into_iter().map(|p| (p, p)).reduce(join))
}

/// Length and tracks in short.
pub fn timeline(doc: &crate::doc::Document) -> Value {
    let line = &doc.timeline;
    let short = |t: &crate::anim::Track| match &t.value {
        Some(v) => v.clone(),
        None => json!(format!("{} keys, {}-{} s{}", t.keys.len(), t.keys[0].0, t.keys[t.keys.len() - 1].0, if t.repeat { ", repeats" } else { "" })),
    };
    let tracks: Map<_, _> = line.tracks.iter().map(|(k, t)| (k.clone(), short(t))).collect();
    json!({"duration": line.duration, "fps": line.fps, "loop": line.looped, "tracks": tracks})
}

fn join(a: (DVec3, DVec3), b: (DVec3, DVec3)) -> (DVec3, DVec3) {
    (a.0.min(b.0), a.1.max(b.1))
}

/// "box > bevel > boolean(…)" as a one-line reminder of how an object is built.
fn recipe(pass: &Pass, id: &str) -> Result<String> {
    let (all, out) = nodes(pass.doc.object(id)?)?;
    fn walk(all: &[crate::doc::Node], id: &str, depth: u32) -> String {
        let Some(n) = all.iter().find(|n| n.id == id).filter(|_| depth < 60) else { return "?".into() };
        let name = if n.enabled { n.id.clone() } else { format!("{}[off]", n.id) };
        match n.inputs.as_slice() {
            [] => name,
            [one] => format!("{} > {name}", walk(all, one, depth + 1)),
            many => format!("{name}({})", many.iter().map(|i| walk(all, i, depth + 1)).collect::<Vec<_>>().join(", ")),
        }
    }
    Ok(walk(all, out, 0))
}

/// One line of facts per object.
pub fn brief(pass: &Pass, id: &str) -> Result<Value> {
    let o = pass.doc.object(id)?;
    let mut v = Map::new();
    v.insert("id".into(), json!(id));
    if o.name != id {
        v.insert("name".into(), json!(o.name));
    }
    let kind = match &o.kind {
        Kind::Mesh { .. } => "mesh",
        Kind::Group => "group",
        Kind::Light(_) => "light",
        Kind::Camera(_) => "camera",
    };
    v.insert("kind".into(), json!(kind));
    if let Some(p) = &o.parent {
        v.insert("parent".into(), json!(p));
    }
    if let Some(m) = &o.material {
        v.insert("material".into(), json!(m));
    }
    if let Some(a) = &o.attach {
        let to = a.to.object.as_deref().unwrap_or("a point");
        v.insert("attached".into(), json!(format!("{} to {} of {to}", a.at, a.to.at)));
    }
    if !o.rig.is_empty() {
        v.insert("bones".into(), json!(o.rig.iter().map(|b| &b.id).collect::<Vec<_>>()));
    }
    if !o.visible {
        v.insert("visible".into(), json!(false));
    }
    if o.locked {
        v.insert("locked".into(), json!(true));
    }
    let facts = || -> Result<Vec<(&str, Value)>> {
        let w = pass.world(id)?;
        let mut f = vec![];
        match world_bounds(pass, id)? {
            Some((a, b)) => f.extend([("size", vec(b - a)), ("min", vec(a)), ("max", vec(b))]),
            None => f.push(("position", vec(w.translation))),
        }
        if let Kind::Mesh { .. } = o.kind {
            let found = pass.object(id)?;
            let m = &found.1;
            f.extend([("recipe", json!(recipe(pass, id)?)), ("faces", json!(m.faces.len()))]);
            if pass.closed(&found) {
                f.push(("volume", json!(round(m.volume() * w.matrix3.determinant().abs()))));
            } else {
                f.push(("closed", json!(false)));
            }
        }
        Ok(f)
    };
    match facts() {
        Ok(f) => v.extend(f.into_iter().map(|(k, x)| (k.to_string(), x))),
        Err(e) => {
            v.insert("error".into(), json!(format!("{e:#}")));
        }
    }
    Ok(Value::Object(v))
}

/// Everything about one object: recipe, tags, problems.
pub fn object(pass: &Pass, id: &str) -> Result<Value> {
    let mut v = brief(pass, id)?;
    let o = pass.doc.object(id)?;
    v["transform"] = serde_json::to_value(&o.transform)?;
    let children: Vec<_> = pass.doc.objects.iter().filter(|(_, c)| c.parent.as_deref() == Some(id)).map(|(k, _)| k).collect();
    if !children.is_empty() {
        v["children"] = json!(children);
    }
    match &o.kind {
        Kind::Mesh { nodes, output } => {
            v["nodes"] = serde_json::to_value(nodes)?;
            v["output"] = json!(output);
            if let Ok((_, m)) = pass.object(id) {
                v["tags"] = tags(&m);
                v["problems"] = json!([mesh_issues(&m), recipe_issues(pass, id)].concat());
            }
        }
        Kind::Light(l) => v["light"] = serde_json::to_value(l)?,
        Kind::Camera(c) => v["camera"] = serde_json::to_value(c)?,
        Kind::Group => {}
    }
    Ok(v)
}

fn tags(m: &Mesh) -> Value {
    let mut t: BTreeMap<&str, (u32, f64, DVec3, DVec3)> = BTreeMap::new();
    for f in &m.faces {
        let a = m.area_vec(f) / 2.0;
        for tag in &f.attr.tags {
            let e = t.entry(tag).or_default();
            e.0 += 1;
            e.1 += a.length();
            e.2 += m.center(f) * a.length();
            e.3 += a;
        }
    }
    let row = |(n, area, c, sum): (u32, f64, DVec3, DVec3)| {
        let mut v = json!({"faces": n, "area": round(area), "center": vec(c / area.max(1e-300))});
        if sum.length() > area * 0.9 {
            v["normal"] = vec(sum.normalize()); // only when the faces agree on a direction
        }
        v
    };
    t.into_iter().map(|(k, x)| (k.to_string(), row(x))).collect::<Map<_, _>>().into()
}

/// Faces matched by a selection, in object space, at any step of the recipe.
pub fn faces(pass: &Pass, id: &str, node: Option<&str>, sel: &Select, limit: usize) -> Result<Value> {
    let m = match node {
        Some(n) => pass.node(id, n)?.1,
        None => pass.object(id)?.1,
    };
    let hit = sel.faces(&m)?;
    let list: Vec<_> = hit
        .iter()
        .take(limit)
        .map(|&i| {
            let f = &m.faces[i as usize];
            json!({"face": i, "center": vec(m.center(f)), "normal": vec(m.normal(f)), "area": round(m.area_vec(f).length() / 2.0),
                   "verts": f.v, "tags": f.attr.tags, "material": f.attr.material})
        })
        .collect();
    Ok(json!({"matched": hit.len(), "shown": list.len(), "faces": list}))
}

pub fn measure(pass: &Pass, a: &Anchor, b: &Anchor) -> Result<Value> {
    let (p, q) = (pass.anchor(a)?, pass.anchor(b)?);
    let mut v = json!({"from": vec(p), "to": vec(q), "delta": vec(q - p), "distance": round(p.distance(q))});
    if let (Some(a), Some(b)) = (&a.object, &b.object) {
        let part = |id: &str| -> Result<Option<Part>> { Ok(part(pass, id).ok().flatten()) };
        if let (Some(a), Some(b)) = (part(a)?, part(b)?) {
            v["surface_gap"] = json!(gap(&a, &b, f64::INFINITY).map(round));
        }
    }
    Ok(v)
}

fn issue(level: &str, code: &str, message: String, fix: &str) -> Value {
    json!({"level": level, "code": code, "message": message, "fix": fix})
}

/// Topology and quality problems of one mesh.
pub fn mesh_issues(m: &Mesh) -> Vec<Value> {
    let mut out = vec![];
    if m.faces.is_empty() {
        return vec![issue("error", "empty", "the recipe produces no geometry".into(), "check the last steps, or delete the object")];
    }
    let edges = m.edges();
    let at = |e: Option<&(u32, u32)>| e.map_or(Value::Null, |e| vec((m.pos[e.0 as usize] + m.pos[e.1 as usize]) / 2.0));
    let open: BTreeSet<_> = edges.iter().filter(|(_, f)| f.len() == 1).map(|(e, _)| *e).collect();
    let multi: BTreeSet<_> = edges.iter().filter(|(_, f)| f.len() > 2).map(|(e, _)| *e).collect();
    if !open.is_empty() {
        let msg = format!("{} open edges, e.g. at {}: this is a surface, not a solid", open.len(), at(open.first()));
        out.push(issue("warning", "open_edges", msg, "fine for sheets and terrain; otherwise add a repair or solidify step"));
    }
    if !multi.is_empty() {
        let msg = format!("{} edges are shared by more than two faces, e.g. at {}", multi.len(), at(multi.first()));
        out.push(issue("error", "non_manifold", msg, "parts touch along an edge or a wall is doubled: overlap them slightly and use boolean union instead of join"));
    }
    let mut dirs: HashMap<(u32, u32), i32> = HashMap::new();
    for (a, b) in m.faces.iter().flat_map(|f| ring(&f.v)) {
        *dirs.entry(edge(a, b)).or_default() += if a < b { 1 } else { -1 };
    }
    let bad = edges.iter().filter(|(e, f)| f.len() == 2 && dirs[*e] != 0).count();
    if bad > 0 {
        out.push(issue("error", "winding", format!("neighbouring faces point in opposite directions along {bad} edges"), "add a repair step"));
    }
    let size = m.bounds().map_or(1.0, |(a, b)| (b - a).length());
    let thin = m.faces.iter().filter(|f| m.area_vec(f).length() < size * size * 1e-12).count();
    if thin > 0 {
        out.push(issue("warning", "degenerate", format!("{thin} faces have no area"), "add a repair step"));
    }
    if open.is_empty() && multi.is_empty() && bad == 0 {
        if m.volume() < 0.0 {
            out.push(issue("error", "inside_out", "the solid is inside out".into(), "add a repair step"));
        }
        if m.faces.iter().map(|f| f.v.len() - 2).sum::<usize>() > EXACT_LIMIT {
            out.push(issue("info", "not_checked", "too dense for the self-intersection check".into(), ""));
        } else if geom::to_manifold(m).is_ok_and(|s| s.has_self_intersections()) {
            out.push(issue("warning", "self_intersection", "the surface passes through itself".into(), "reduce the bevel, inset or offset that causes it, or combine overlapping parts with boolean union"));
        }
    }
    out
}

/// Mistakes that produce valid geometry, so nothing else reports them: cutters that cut nothing.
pub fn recipe_issues(pass: &Pass, id: &str) -> Vec<Value> {
    let Ok((all, _)) = pass.doc.object(id).and_then(|o| nodes(o)) else { return vec![] };
    let bounds = |n: &String| pass.node(id, n).ok().and_then(|(_, m)| m.bounds());
    let mut out = vec![];
    for n in all.iter().filter(|n| n.enabled && n.op_name() == "boolean" && n.op.get("mode").is_some_and(|m| m != "union")) {
        let Some((lo, hi)) = n.inputs.first().and_then(bounds) else { continue };
        for i in &n.inputs[1..] {
            if bounds(i).is_some_and(|(a, b)| a.cmpgt(hi).any() || b.cmplt(lo).any()) {
                let msg = format!("'{i}' does not reach '{}', so '{}' has no effect there", n.inputs[0], n.id);
                out.push(issue("warning", "missed_cut", msg, "compare positions with inspect (node), then move that input"));
            }
        }
    }
    out
}

struct Part {
    id: String,
    min: DVec3,
    max: DVec3,
    world: Arc<Mesh>,
}

fn part(pass: &Pass, id: &str) -> Result<Option<Part>> {
    let mut m = (*pass.object(id)?.1).clone();
    if pass.doc.object(id)?.rig.is_empty() {
        let w: DAffine3 = pass.world(id)?;
        m.transform(&w);
    } else {
        m.pos = pass.posed(id)?;
    }
    Ok(m.bounds().map(|(min, max)| Part { id: id.into(), min, max, world: Arc::new(m) }))
}

fn box_gap(a: &Part, b: &Part) -> f64 {
    (a.min - b.max).max(b.min - a.max).max(DVec3::ZERO).length()
}

/// Distance between surfaces, 0 when they touch or overlap. None if it cannot be computed exactly.
fn gap(a: &Part, b: &Part, search: f64) -> Option<f64> {
    if a.world.faces.len() + b.world.faces.len() > EXACT_LIMIT {
        return None;
    }
    let reach = search.min((a.max.max(b.max) - a.min.min(b.min)).length() * 1.01);
    let (x, y) = (geom::to_manifold(&a.world).ok()?, geom::to_manifold(&b.world).ok()?);
    Some(x.min_gap(&y, reach))
}

/// Problems of every visible object, plus how parts relate in space.
pub fn validate(pass: &Pass, only: Option<&BTreeSet<String>>) -> Result<Value> {
    let mut issues = vec![];
    let mut parts = vec![];
    for (id, o) in &pass.doc.objects {
        if !matches!(o.kind, Kind::Mesh { .. }) {
            continue;
        }
        let wanted = only.is_none_or(|s| s.contains(id));
        let mut add = |mut i: Value| {
            i["object"] = json!(id);
            issues.push(i);
        };
        match pass.object(id) {
            Err(e) if wanted => add(issue("error", "recipe", format!("{e:#}"), "fix the named step with update_node")),
            Err(_) => {}
            Ok((_, m)) => {
                if wanted {
                    mesh_issues(&m).into_iter().chain(recipe_issues(pass, id)).for_each(&mut add);
                }
                if pass.doc.shown(id) {
                    parts.extend(part(pass, id)?);
                }
            }
        }
    }
    // Parts closer than this count as touching.
    let touch = 1e-4;
    let mut group: Vec<usize> = (0..parts.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for i in 0..parts.len() {
        for j in i + 1..parts.len() {
            let (a, b) = (&parts[i], &parts[j]);
            if root(&mut group, i) == root(&mut group, j) || box_gap(a, b) > touch {
                continue;
            }
            // Open or very dense meshes fall back to "boxes touch".
            if gap(a, b, touch * 2.0).is_none_or(|g| g <= touch) {
                let (x, y) = (root(&mut group, i), root(&mut group, j));
                group[x] = y;
            }
        }
    }
    let grounded: BTreeSet<usize> =
        (0..parts.len()).filter(|&i| parts[i].min.z <= touch).map(|i| root(&mut group, i)).collect();
    for i in 0..parts.len() {
        let r = root(&mut group, i);
        let wanted = only.is_none_or(|s| s.contains(&parts[i].id));
        if !wanted || grounded.contains(&r) || parts.len() < 2 {
            continue;
        }
        let mut near: Option<(f64, usize)> = None;
        for j in (0..parts.len()).filter(|&j| root(&mut group.clone(), j) != r) {
            let d = box_gap(&parts[i], &parts[j]);
            if near.is_none_or(|n| d < n.0) {
                near = Some((d, j));
            }
        }
        if let Some((d, j)) = near {
            let d = gap(&parts[i], &parts[j], f64::INFINITY).unwrap_or(d);
            let msg = format!("touches neither the ground nor anything standing on it; nearest is '{}', {} m away", parts[j].id, round(d));
            let mut v = issue("warning", "floating", msg, "use place to attach it, unless it is meant to float");
            v["object"] = json!(parts[i].id);
            issues.push(v);
        }
    }
    let count = |l: &str| issues.iter().filter(|i| i["level"] == l).count();
    Ok(json!({"ok": count("error") == 0, "errors": count("error"), "warnings": count("warning"),
              "checked": parts.len(), "issues": issues}))
}

/// Overlap volume of two objects; the honest answer to "do these collide?".
pub fn overlap(pass: &Pass, a: &str, b: &str) -> Result<Value> {
    let empty = || anyhow::anyhow!("both objects need geometry");
    let (a, b) = (part(pass, a)?.ok_or_else(empty)?, part(pass, b)?.ok_or_else(empty)?);
    if box_gap(&a, &b) > 0.0 {
        return Ok(json!({"overlap_volume": 0.0, "surface_gap": gap(&a, &b, f64::INFINITY).map(round)}));
    }
    let (x, y) = (geom::to_manifold(&a.world)?, geom::to_manifold(&b.world)?);
    Ok(json!({"overlap_volume": round(x.intersection(&y).volume()), "surface_gap": round(x.min_gap(&y, 1.0))}))
}

// ---- meshes for the renderer ------------------------------------------------------------------

/// Material of each render slot; slot 0 (None) is the object's own material.
pub fn slots(m: &Mesh) -> Vec<Option<String>> {
    let mut out = vec![None];
    for f in &m.faces {
        if f.attr.material.is_some() && !out.contains(&f.attr.material) {
            out.push(f.attr.material.clone());
        }
    }
    out
}

/// Normal of every face corner: smooth across gentle edges, sharp across hard ones.
pub fn corner_normals(m: &Mesh, degrees: f64) -> Vec<Vec<DVec3>> {
    let area: Vec<DVec3> = m.faces.iter().map(|f| m.area_vec(f)).collect();
    let unit: Vec<DVec3> = area.iter().map(|a| a.normalize_or_zero()).collect();
    let mut around = vec![vec![]; m.pos.len()];
    for (i, f) in m.faces.iter().enumerate() {
        f.v.iter().for_each(|&v| around[v as usize].push(i));
    }
    let cos = degrees.to_radians().cos();
    let corner = |i: usize, v: u32| {
        let near = around[v as usize].iter().filter(|&&j| unit[i].dot(unit[j]) >= cos);
        let n = near.map(|&j| area[j]).sum::<DVec3>().normalize_or_zero();
        if n == DVec3::ZERO { unit[i] } else { n }
    };
    m.faces.iter().enumerate().map(|(i, f)| f.v.iter().map(|&v| corner(i, v)).collect()).collect()
}

/// Unit vector as two 16-bit numbers (octahedral mapping).
fn pack_normal(n: DVec3) -> [i16; 2] {
    let n = n / (n.x.abs() + n.y.abs() + n.z.abs()).max(1e-300);
    let (mut x, mut y) = (n.x, n.y);
    if n.z < 0.0 {
        let sign = |v: f64| if v < 0.0 { -1.0 } else { 1.0 };
        (x, y) = ((1.0 - n.y.abs()) * sign(n.x), (1.0 - n.x.abs()) * sign(n.y));
    }
    [x, y].map(|v| (v * 32767.0).round() as i16)
}

/// Binary layout documented in docs/ARCHITECTURE.md; read by forma-render.
pub fn render_bytes(m: &Mesh, skin: Option<&[crate::rig::Weight]>) -> Vec<u8> {
    let slots = slots(m);
    let normals = corner_normals(m, 35.0);
    // Corners of a vertex that share a normal share a render vertex. Few differ, so a short list beats hashing.
    let mut variants: Vec<Vec<([i16; 2], u32)>> = vec![vec![]; m.pos.len()];
    let mut verts: Vec<u8> = Vec::with_capacity(m.pos.len() * 16);
    let mut count = 0u32;
    let mut weights: Vec<u8> = vec![];
    let put = |out: &mut Vec<u8>, p: DVec3| p.as_vec3().to_array().iter().for_each(|x| out.extend(x.to_le_bytes()));
    let mut by_slot: Vec<(Vec<u32>, Vec<u32>)> = vec![Default::default(); slots.len()];
    for (t, i) in m.triangles() {
        let f = &m.faces[i as usize];
        let slot = if slots.len() == 1 { 0 } else { slots.iter().position(|s| *s == f.attr.material).unwrap() };
        for v in t {
            let n = pack_normal(normals[i as usize][f.v.iter().position(|x| *x == v).unwrap()]);
            let list = &mut variants[v as usize];
            let index = list.iter().find(|x| x.0 == n).map_or(count, |x| x.1);
            if index == count {
                list.push((n, count));
                count += 1;
                put(&mut verts, m.pos[v as usize]);
                n.iter().for_each(|x| verts.extend(x.to_le_bytes()));
                weights.extend(skin.iter().flat_map(|s| s[v as usize].as_flattened()));
            }
            by_slot[slot].0.push(index);
        }
        by_slot[slot].1.push(i);
    }
    // Triangles left where a face has a hole are one face to the eye: hide the lines between them.
    let inner = |f: &[u32]| {
        let [a, b] = f else { return false };
        let (a, b) = (&m.faces[*a as usize], &m.faces[*b as usize]);
        a.v.len() == 3 && b.v.len() == 3 && a.attr == b.attr && m.normal(a).dot(m.normal(b)) > 1.0 - 1e-9
    };
    let mut edges: Vec<_> = m.edges().into_iter().filter(|(_, f)| !inner(f)).map(|(e, _)| e).collect();
    edges.sort_unstable();
    let indices: usize = by_slot.iter().map(|s| s.0.len()).sum();
    let mut out = Vec::with_capacity(20 + verts.len() + indices / 3 * 16 + edges.len() * 32);
    let word = |out: &mut Vec<u8>, x: u32| out.extend(x.to_le_bytes());
    [0x324D5246, count, indices as u32, slots.len() as u32, edges.len() as u32].into_iter().for_each(|x| word(&mut out, x));
    out.extend(verts);
    by_slot.iter().flat_map(|s| &s.0).for_each(|x| word(&mut out, *x));
    by_slot.iter().flat_map(|s| &s.1).for_each(|x| word(&mut out, *x));
    let mut first = 0;
    for (i, s) in by_slot.iter().enumerate() {
        [first, s.0.len() as u32, i as u32].into_iter().for_each(|x| word(&mut out, x));
        first += s.0.len() as u32;
    }
    for (a, b) in edges {
        word(&mut out, a);
        word(&mut out, b);
        put(&mut out, m.pos[a as usize]);
        put(&mut out, m.pos[b as usize]);
    }
    out.extend(weights);
    out
}
