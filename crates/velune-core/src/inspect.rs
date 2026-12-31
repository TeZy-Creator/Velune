//! Facts about the scene, for agents that cannot see and people who want numbers.
use crate::doc::{Anchor, Kind};
use crate::eval::{Pass, nodes};
use crate::geom;
use crate::mesh::{CHUNK, Face, Mesh, Use, each};
use crate::select::Select;
use anyhow::Result;
use glam::{DAffine3, DVec3};
use manifold_rust::collider::distance_triangle_triangle_squared;
use manifold_rust::linalg::Vec3;
use rayon::prelude::*;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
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

/// World bounds of a mesh object or an effect, or of everything below a group.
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
        Kind::Effect(e) => {
            let ([w, d, h], m) = (e.size(), pass.world(id)?);
            let corner = |i: usize| m.transform_point3(DVec3::new(w * ((i & 1) as f64 - 0.5), d * ((i >> 1 & 1) as f64 - 0.5), h * (i >> 2) as f64));
            Ok((0..8).map(corner).map(|p| (p, p)).reduce(join))
        }
        _ => Ok(None),
    }
}

fn bounds(pass: &Pass, id: &str) -> Result<Option<(DVec3, DVec3)>> {
    if !pass.bends(id)? {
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

/// The shortest useful description: "leg_2 mesh oak 0.04x0.04x0.7 at 0.7,0.3,0.35 in table".
pub fn line(pass: &Pass, id: &str) -> Result<String> {
    let o = pass.doc.object(id)?;
    let list = |v: DVec3, by: &str| v.to_array().map(|x| ((x * 1000.0).round() / 1000.0 + 0.0).to_string()).join(by);
    let kind = match &o.kind {
        Kind::Mesh { .. } => "mesh",
        Kind::Group => "group",
        Kind::Light(_) => "light",
        Kind::Camera(_) => "camera",
        Kind::Effect(_) => "effect",
    };
    let mut out = format!("{id} {kind}");
    if let Some(m) = &o.material {
        out += &format!(" {m}");
    }
    match world_bounds(pass, id) {
        Ok(Some((a, b))) => out += &format!(" {} at {}", list(b - a, "x"), list((a + b) / 2.0, ",")),
        Ok(None) => out += &format!(" at {}", list(pass.world(id)?.translation, ",")),
        Err(e) => out += &format!(" ERROR {e:#}"),
    }
    if let Some(p) = &o.parent {
        out += &format!(" in {p}");
    }
    for (on, word) in [(!o.visible, " hidden"), (o.locked, " locked")] {
        if on {
            out += word;
        }
    }
    Ok(out)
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
        Kind::Effect(_) => "effect",
    };
    v.insert("kind".into(), json!(kind));
    if let Some(p) = &o.physics {
        v.insert("physics".into(), crate::session::changes(p));
    }
    if let Some(moment) = &pass.doc.moment && let Some(shards) = moment.bones(id) {
        v.insert("broken_into".into(), json!(shards.len()));
    }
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
            let known = pass.facts(&found);
            if known.closed {
                f.push(("volume", json!(round(known.volume * w.matrix3.determinant().abs()))));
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
            if let Ok(found) = pass.object(id) {
                v["tags"] = tags(&found.1);
                v["problems"] = json!([pass.facts(&found).issues.clone(), recipe_issues(pass, id)].concat());
            }
        }
        Kind::Light(l) => v["light"] = serde_json::to_value(l)?,
        Kind::Camera(c) => v["camera"] = serde_json::to_value(c)?,
        Kind::Effect(e) => v["effect"] = serde_json::to_value(e)?,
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
                   "verts": f.v[..], "tags": f.attr.tags, "material": f.attr.material})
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
            v["surface_gap"] = json!(gap(&a, &b).map(round));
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
    // The edges of a clean mesh are known to be fine.
    let edges = if m.clean { Mesh::default().edges() } else { m.edges() };
    let at = |e: Option<&(u32, u32)>| e.map_or(Value::Null, |e| vec((m.pos[e.0 as usize] + m.pos[e.1 as usize]) / 2.0));
    let open: BTreeSet<_> = edges.iter().filter(|(_, f)| f.len() == 1).map(|(e, _)| e).collect();
    let multi: BTreeSet<_> = edges.iter().filter(|(_, f)| f.len() > 2).map(|(e, _)| e).collect();
    if !open.is_empty() {
        let msg = format!("{} open edges, e.g. at {}: this is a surface, not a solid", open.len(), at(open.first()));
        out.push(issue("warning", "open_edges", msg, "fine for sheets and terrain; otherwise add a repair or solidify step"));
    }
    if !multi.is_empty() {
        let msg = format!("{} edges are shared by more than two faces, e.g. at {}", multi.len(), at(multi.first()));
        out.push(issue("error", "non_manifold", msg, "parts touch along an edge or a wall is doubled: overlap them slightly and use boolean union instead of join"));
    }
    let bad = edges.iter().filter(|(_, f)| f.len() == 2 && f[0].forward() == f[1].forward()).count();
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
        if m.clean || geom::apart_from_itself(m) {
            // Proven in a moment; the exact test below is only for what looks suspicious.
        } else if m.faces.iter().map(|f| f.v.len() - 2).sum::<usize>() > EXACT_LIMIT {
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
        // What a chain of cuts started from is at least as large as what this cut finds.
        let mut first = n.inputs.first();
        while let Some(b) = first.and_then(|f| all.iter().find(|x| x.id == *f)).filter(|b| b.enabled && b.op.get("mode").is_some_and(|m| m == "difference")) {
            first = b.inputs.first();
        }
        let Some((lo, hi)) = first.and_then(bounds) else { continue };
        for i in &n.inputs[1..] {
            if bounds(i).is_some_and(|(a, b)| a.cmpgt(hi).any() || b.cmplt(lo).any()) {
                let msg = format!("'{i}' does not reach '{}', so '{}' has no effect there", n.inputs[0], n.id);
                out.push(issue("warning", "missed_cut", msg, "compare positions with inspect (node), then move that input"));
            }
        }
    }
    out
}

/// An object where it stands in the world.
struct Part {
    id: String,
    min: DVec3,
    max: DVec3,
    mesh: Arc<Mesh>,
    /// The points of the mesh in the world.
    pos: Vec<DVec3>,
}

fn part(pass: &Pass, id: &str) -> Result<Option<Part>> {
    let mesh = pass.object(id)?.1;
    let pos = if !pass.bends(id)? {
        let w: DAffine3 = pass.world(id)?;
        mesh.pos.iter().map(|p| w.transform_point3(*p)).collect()
    } else {
        pass.posed(id)?
    };
    let used = mesh.faces.iter().flat_map(|f| &f.v).map(|&v| pos[v as usize]);
    let bounds = used.map(|p| (p, p)).reduce(join);
    Ok(bounds.map(|(min, max)| Part { id: id.into(), min, max, mesh, pos }))
}

fn box_gap(a: &Part, b: &Part) -> f64 {
    (a.min - b.max).max(b.min - a.max).max(DVec3::ZERO).length()
}

/// Distance between surfaces, 0 when they touch or overlap. None if it cannot be computed exactly.
fn gap(a: &Part, b: &Part) -> Option<f64> {
    (a.mesh.faces.len() + b.mesh.faces.len() <= EXACT_LIMIT).then(|| apart(a, b, None))
}

/// Distance between surfaces however far away. A first guess along the vertices rules out nearly every pair of triangles.
/// Whoever only wants to know whether it is at most `enough` gets any such distance, or one that is larger.
fn apart(a: &Part, b: &Part, enough: Option<f64>) -> f64 {
    type Tri = [DVec3; 3];
    let mut best = f64::INFINITY;
    if let Some(enough) = enough {
        best = enough * 2.0;
    } else {
        let nearest = |m: &Part, p: DVec3| m.pos.iter().copied().min_by(|x, y| x.distance_squared(p).total_cmp(&y.distance_squared(p))).unwrap_or(p);
        let mut p = (b.min + b.max) / 2.0;
        for m in [a, b, a, b] {
            let q = nearest(m, p);
            (best, p) = (p.distance(q), q);
        }
    }
    let enough = enough.unwrap_or(0.0);
    let boxed = |t: &[DVec3]| t.iter().fold((t[0], t[0]), |(lo, hi), &p| (lo.min(p), hi.max(p)));
    let gap = |a: (DVec3, DVec3), b: (DVec3, DVec3)| (a.0 - b.1).max(b.0 - a.1).max(DVec3::ZERO).length();
    let close = |m: &Part, other: &Part| {
        let other = (other.min, other.max);
        let mut out = vec![];
        for f in &m.mesh.faces {
            let (lo, hi) = f.v.iter().map(|&v| m.pos[v as usize]).map(|p| (p, p)).reduce(join).unwrap_or_default();
            if gap((lo, hi), other) < best {
                let tris = m.mesh.triangulate(f).into_iter().map(|t| t.map(|v| m.pos[v as usize]));
                out.extend(tris.map(|t| (gap(boxed(&t), other), boxed(&t), t)).filter(|t| t.0 < best));
            }
        }
        out.sort_by(|x: &(f64, (DVec3, DVec3), Tri), y| x.0.total_cmp(&y.0));
        out
    };
    let (ours, theirs) = (close(a, b), close(b, a));
    let plain = |t: &Tri| t.map(|p| Vec3::new(p.x, p.y, p.z));
    for (da, box_a, t) in &ours {
        if *da >= best || best <= enough {
            break;
        }
        for (db, box_b, u) in &theirs {
            if *db >= best || best <= enough {
                break;
            }
            if gap(*box_a, *box_b) < best {
                best = best.min(distance_triangle_triangle_squared(plain(t), plain(u)).sqrt());
            }
        }
    }
    best
}

/// Problems of every visible object, plus how parts relate in space.
pub fn validate(pass: &Pass, only: Option<&BTreeSet<String>>) -> Result<Value> {
    let (ev, doc) = (pass.evaluator(), pass.doc);
    let meshes: Vec<&String> = doc.objects.iter().filter(|(_, o)| matches!(o.kind, Kind::Mesh { .. })).map(|o| o.0).collect();
    let look = |pass: &Pass, id: &String| -> Result<(Vec<Value>, Option<Part>)> {
        let wanted = only.is_none_or(|s| s.contains(id));
        let (mut own, world) = match pass.object(id) {
            Err(e) if wanted => (vec![issue("error", "recipe", format!("{e:#}"), "fix the named step with update_node")], None),
            Err(_) => (vec![], None),
            Ok(found) => {
                let own = if wanted { pass.facts(&found).issues.iter().cloned().chain(recipe_issues(pass, id)).collect() } else { vec![] };
                (own, if doc.shown(id) { part(pass, id)? } else { None })
            }
        };
        own.iter_mut().for_each(|i| i["object"] = json!(id));
        Ok((own, world))
    };
    // A few objects at a time on every core.
    let seen: Vec<Vec<(Vec<Value>, Option<Part>)>> = meshes.par_chunks(8).map(|ids| {
        let pass = ev.pass(doc)?;
        ids.iter().map(|id| look(&pass, id)).collect::<Result<_>>()
    }).collect::<Result<_>>()?;
    let (issues, parts): (Vec<_>, Vec<_>) = seen.into_iter().flatten().unzip();
    let mut issues: Vec<Value> = issues.into_iter().flatten().collect();
    let parts: Vec<Part> = parts.into_iter().flatten().collect();
    // Parts closer than this count as touching.
    let touch = 1e-4;
    // The ground is one more member: parts that both stand on it need no comparing.
    let ground = parts.len();
    let mut group: Vec<usize> = (0..ground).map(|i| if parts[i].min.z <= touch { ground } else { i }).chain([ground]).collect();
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
            if a.mesh.faces.len() + b.mesh.faces.len() > EXACT_LIMIT || apart(a, b, Some(touch)) <= touch {
                let (x, y) = (root(&mut group, i), root(&mut group, j));
                group[x.min(y)] = x.max(y);
            }
        }
    }
    for i in 0..parts.len() {
        let r = root(&mut group, i);
        let wanted = only.is_none_or(|s| s.contains(&parts[i].id));
        if !wanted || r == root(&mut group, ground) || parts.len() < 2 {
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
            let d = gap(&parts[i], &parts[j]).unwrap_or(d);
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
        return Ok(json!({"overlap_volume": 0.0, "surface_gap": gap(&a, &b).map(round)}));
    }
    let solid = |p: &Part, id: &str| -> Result<_> {
        let mut m = Mesh { pos: p.pos.clone(), faces: p.mesh.faces.clone(), clean: false };
        if !pass.bends(id)? && pass.world(id)?.matrix3.determinant() < 0.0 {
            m.flip();
        }
        geom::to_manifold(&m)
    };
    let (x, y) = (solid(&a, &a.id)?, solid(&b, &b.id)?);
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

/// One normal for each corner of each face, face after face.
pub struct Corners {
    start: Vec<u32>,
    normals: Vec<DVec3>,
}

impl Corners {
    pub fn of(&self, face: usize) -> &[DVec3] {
        &self.normals[self.start[face] as usize..self.start[face + 1] as usize]
    }
}

/// Normal of every face corner: smooth across gentle edges, sharp across hard ones.
pub fn corner_normals(m: &Mesh, degrees: f64) -> Corners {
    let (area, unit): (Vec<DVec3>, Vec<DVec3>) = each(m.faces.len(), m.faces.len(), |i| { let a = m.area_vec(&m.faces[i]); (a, a.normalize_or_zero()) }).into_iter().unzip();
    let around = m.around();
    let cos = degrees.to_radians().cos();
    let corner = |i: usize, v: u32| {
        let near = around.of(v as usize).iter().filter(|&&j| unit[i].dot(unit[j as usize]) >= cos);
        let n = near.map(|&j| area[j as usize]).sum::<DVec3>().normalize_or_zero();
        if n == DVec3::ZERO { unit[i] } else { n }
    };
    let mut start = Vec::with_capacity(m.faces.len() + 1);
    start.push(0);
    m.faces.iter().for_each(|f| start.push(start[start.len() - 1] + f.v.len() as u32));
    let part = |(k, faces): (usize, &[Face])| -> Vec<DVec3> {
        faces.iter().enumerate().flat_map(|(i, f)| f.v.iter().map(move |&v| (k * CHUNK + i, v))).map(|(i, v)| corner(i, v)).collect()
    };
    Corners { start, normals: {
        let parts: Vec<&[Face]> = m.faces.chunks(CHUNK).collect();
        each(parts.len(), m.faces.len(), |k| part((k, parts[k]))).concat()
    } }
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

/// Binary layout documented in docs/ARCHITECTURE.md; read by velune-render.
pub fn render_bytes(m: &Mesh, skin: Option<&[crate::rig::Weight]>, wet: bool, damp: bool) -> Vec<u8> {
    const NONE: u32 = u32::MAX;
    let slots = slots(m);
    let normals = corner_normals(m, if wet { 180.0 } else { 35.0 });
    let packed: Vec<[i16; 2]> = each(normals.normals.len(), normals.normals.len(), |i| pack_normal(normals.normals[i]));
    let tris = m.triangles();
    // Corners of a vertex that share a normal share a render vertex: a short chain per vertex beats hashing.
    let mut head = vec![NONE; m.pos.len()];
    let mut next: Vec<u32> = Vec::with_capacity(m.pos.len());
    let mut source: Vec<u32> = Vec::with_capacity(m.pos.len());
    let mut verts: Vec<[u32; 4]> = Vec::with_capacity(m.pos.len());
    let mut by_slot: Vec<(Vec<u32>, Vec<u32>)> = vec![Default::default(); slots.len()];
    for (t, i) in &tris {
        let f = &m.faces[*i as usize];
        let slot = if slots.len() == 1 { 0 } else { slots.iter().position(|s| *s == f.attr.material).unwrap() };
        for v in t {
            let n = packed[normals.start[*i as usize] as usize + f.v.iter().position(|x| x == v).unwrap()];
            let bits = bytemuck::cast(n);
            let mut at = head[*v as usize];
            while at != NONE && verts[at as usize][3] != bits {
                at = next[at as usize];
            }
            if at == NONE {
                at = verts.len() as u32;
                let [x, y, z] = m.pos[*v as usize].as_vec3().to_array().map(f32::to_bits);
                verts.push([x, y, z, bits]);
                source.push(*v);
                next.push(std::mem::replace(&mut head[*v as usize], at));
            }
            by_slot[slot].0.push(at);
        }
        by_slot[slot].1.push(*i);
    }
    // Triangles left where a face has a hole are one face to the eye: hide the lines between them.
    let inner = |f: &[Use]| {
        let [a, b] = f else { return false };
        let (a, b) = (&m.faces[a.face()], &m.faces[b.face()]);
        a.v.len() == 3 && b.v.len() == 3 && a.attr == b.attr && m.normal(a).dot(m.normal(b)) > 1.0 - 1e-9
    };
    let table = if wet { crate::mesh::Edges::new(0, std::iter::empty()) } else { m.edges() };
    let edges: Vec<[u32; 2]> = table.iter().filter(|(_, f)| !inner(f)).map(|((a, b), _)| [head[a as usize], head[b as usize]]).collect();
    let mut groups: Vec<[u32; 3]> = vec![];
    for (i, s) in by_slot.iter().enumerate() {
        groups.push([groups.last().map_or(0, |g| g[0] + g[1]), s.0.len() as u32, i as u32]);
    }
    let weights: Vec<crate::rig::Weight> = skin.map_or(vec![], |s| source.iter().map(|&v| s[v as usize]).collect());
    // Two bytes are enough for the corners of most meshes; padded to an even number of them.
    let narrow = verts.len() <= 65536;
    let short: Vec<u16> = if narrow { by_slot.iter().flat_map(|s| &s.0).map(|&i| i as u16).chain((tris.len() % 2 == 1).then_some(0)).collect() } else { vec![] };
    let flags = narrow as u32 | (wet as u32) << 1 | (damp as u32) << 2;
    let header = [0x344D5246, verts.len() as u32, tris.len() as u32 * 3, slots.len() as u32, edges.len() as u32, flags];
    let mut parts: Vec<&[u8]> = vec![bytemuck::cast_slice(&header), bytemuck::cast_slice(&verts)];
    if narrow {
        parts.push(bytemuck::cast_slice(&short));
    } else {
        parts.extend(by_slot.iter().map(|s| bytemuck::cast_slice::<u32, u8>(&s.0)));
    }
    if !wet {
        parts.extend(by_slot.iter().map(|s| bytemuck::cast_slice::<u32, u8>(&s.1)));
    }
    parts.push(bytemuck::cast_slice(&groups));
    if !wet {
        parts.push(bytemuck::cast_slice(&source));
    }
    parts.extend([bytemuck::cast_slice(&edges), weights.as_flattened().as_flattened()]);
    parts.concat()
}
