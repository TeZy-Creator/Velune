//! glTF 2.0: binary export with hierarchy, PBR materials, lights, cameras, bones and animation; import of meshes and materials.
use super::{Imported, ImportedNode, image, obj::to_hex, y_up};
use crate::doc::{Kind, LightKind, Material, hex};
use crate::anim;
use crate::eval::Pass;
use crate::inspect;
use crate::mesh::{Attr, Mesh};
use anyhow::{Context, Result, bail};
use glam::{DAffine3, DMat4, DVec3, Mat4, Quat, Vec3};
use serde_json::{Map, Value, json};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

fn linear(c: &str) -> Result<[f64; 3]> {
    Ok(hex(c)?.map(|x| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }))
}

fn srgb(x: f32) -> f64 {
    let x = x as f64;
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

fn material(name: &str, m: &Material) -> Result<Value> {
    let ([r, g, b], e) = (linear(&m.color)?, linear(&m.emissive)?);
    let mut v = json!({"name": name, "pbrMetallicRoughness": {"baseColorFactor": [r, g, b, m.opacity],
        "metallicFactor": m.metallic, "roughnessFactor": m.roughness}});
    if m.opacity < 1.0 {
        v["alphaMode"] = json!("BLEND");
    }
    let mut ext = Map::new();
    if m.emissive_strength > 0.0 {
        v["emissiveFactor"] = json!(e);
        ext.insert("KHR_materials_emissive_strength".into(), json!({"emissiveStrength": m.emissive_strength}));
    }
    if m.clearcoat > 0.0 {
        ext.insert("KHR_materials_clearcoat".into(), json!({"clearcoatFactor": m.clearcoat, "clearcoatRoughnessFactor": 0.08}));
    }
    if m.transmission > 0.0 {
        ext.insert("KHR_materials_transmission".into(), json!({"transmissionFactor": m.transmission}));
    }
    if !ext.is_empty() {
        v["extensions"] = ext.into();
    }
    Ok(v)
}

/// The built-in textures as ordinary pictures: (colour, normal, roughness), PNG encoded.
fn pictures(own: Option<Arc<Vec<u8>>>, m: &Material) -> Result<Vec<(&'static str, Vec<u8>)>> {
    let Some(name) = &m.texture else { return Ok(vec![]) };
    let size = image::SIZE;
    if name.starts_with("image:") {
        let Some(data) = own else { return Ok(vec![]) };
        return Ok(vec![("color", image::png(size, size, &data)?)]);
    }
    let Some(data) = velune_texture::shared(name) else { return Ok(vec![]) };
    let a = linear(&m.color)?;
    let b = m.color2.as_ref().map_or(Ok(a.map(|x| x * 0.45)), |c| linear(c))?;
    let table: Vec<[u8; 3]> = (0..256)
        .map(|k| [0, 1, 2].map(|i| (srgb((a[i] + (b[i] - a[i]) * k as f64 / 255.0) as f32) * 255.0).round() as u8))
        .collect();
    let (mut color, mut normal, mut rough) = (data.to_vec(), data.to_vec(), data.to_vec());
    for (i, px) in data.as_chunks::<4>().0.iter().enumerate() {
        let [r, g, b] = table[px[0] as usize];
        color[4 * i..4 * i + 4].copy_from_slice(&[r, g, b, 255]);
        // Green points up in glTF, down the rows here.
        let [x, y] = [px[1] as f64 / 127.5 - 1.0, 1.0 - px[2] as f64 / 127.5].map(|v| v * m.bump);
        let n = DVec3::new(x, y, (1.0 - x * x - y * y).max(0.05).sqrt()).normalize();
        let n = (n * 0.5 + 0.5) * 255.0;
        normal[4 * i..4 * i + 4].copy_from_slice(&[n.x as u8, n.y as u8, n.z as u8, 255]);
        let k = (m.roughness + (px[3] as f64 / 255.0 - 0.5)).clamp(0.05, 1.0);
        rough[4 * i..4 * i + 4].copy_from_slice(&[255, (k * 255.0) as u8, (m.metallic * 255.0) as u8, 255]);
    }
    let mut out = vec![("color", color), ("rough", rough)];
    if m.bump > 0.0 {
        out.push(("normal", normal));
    }
    out.into_par_iter().map(|(k, p)| Ok((k, image::png(size, size, &p)?))).collect()
}

/// Matrix relative to the parent, if that is exported too.
fn local(pass: &Pass, id: &str, inside: &dyn Fn(&String) -> bool) -> Result<DAffine3> {
    let o = pass.doc.object(id)?;
    if o.attach.is_none() && o.parent.as_ref().is_none_or(inside) {
        return o.transform.matrix(&pass.params);
    }
    let up = o.parent.as_ref().filter(|p| inside(p)).map_or(Ok(DAffine3::IDENTITY), |p| pass.world(p))?;
    Ok(up.inverse() * pass.world(id)?)
}

/// One mesh to write, and the materials of its slots: (as painted, as seen).
struct Job {
    mesh: Arc<Mesh>,
    skin: Option<crate::rig::Skin>,
    looks: Vec<(Option<String>, Option<String>)>,
    stretch: DVec3,
}

/// The triangles of one material, as bytes.
struct Part {
    look: Option<String>,
    pos: Vec<u8>,
    nor: Vec<u8>,
    tex: Vec<u8>,
    idx: Vec<u8>,
    hold: [Vec<u8>; 2],
    lo: Vec3,
    hi: Vec3,
}

impl Job {
    fn parts(&self, doc: &crate::doc::Document) -> Vec<Part> {
        const NONE: u32 = u32::MAX;
        let mesh = &self.mesh;
        let normals = inspect::corner_normals(mesh, 35.0);
        let tris = mesh.triangles();
        let mut out = vec![];
        for (slot, name) in &self.looks {
            let look = name.as_ref().and_then(|k| doc.materials.get(k)).filter(|m| m.texture.is_some());
            // The corners made for each vertex, as a chain: (normal, side, next).
            let mut head = vec![NONE; mesh.pos.len()];
            let mut made: Vec<([u32; 3], u8, u32)> = vec![];
            let mut p = Part {
                look: name.clone(), pos: vec![], nor: vec![], tex: vec![], idx: vec![], hold: Default::default(), lo: Vec3::INFINITY, hi: Vec3::NEG_INFINITY,
            };
            for (t, fi) in &tris {
                let f = &mesh.faces[*fi as usize];
                if self.looks.len() > 1 && f.attr.material != *slot {
                    continue;
                }
                // Same projection as the viewport: along the main axis of the face, in metres.
                let side = if look.is_none() { 0 } else {
                    let a = mesh.normal(f).abs();
                    if a.z >= a.x && a.z >= a.y { 0 } else if a.y >= a.x { 1 } else { 2 }
                };
                for &v in t {
                    let n = normals.of(*fi as usize)[f.v.iter().position(|x| *x == v).unwrap()].as_vec3();
                    let bits = n.to_array().map(f32::to_bits);
                    let mut i = head[v as usize];
                    while i != NONE && (made[i as usize].0 != bits || made[i as usize].1 != side) {
                        i = made[i as usize].2;
                    }
                    if i == NONE {
                        i = made.len() as u32;
                        made.push((bits, side, std::mem::replace(&mut head[v as usize], i)));
                        let at = mesh.pos[v as usize].as_vec3();
                        (p.lo, p.hi) = (p.lo.min(at), p.hi.max(at));
                        p.pos.extend(bytemuck::cast::<_, [u8; 12]>(at.to_array()));
                        p.nor.extend(bytemuck::cast::<_, [u8; 12]>(n.to_array()));
                        if let Some(s) = &self.skin {
                            // Unused places must name bone 0.
                            let [bone, share] = s[v as usize];
                            p.hold[0].extend([0, 1, 2, 3].map(|k| if share[k] > 0 { bone[k] } else { 0 }));
                            p.hold[1].extend(share);
                        }
                        if let Some(m) = look {
                            let q = mesh.pos[v as usize] * self.stretch / m.texture_scale;
                            let uv = [[q.x, q.y], [q.x, q.z], [q.y, q.z]][side as usize].map(|x| x as f32);
                            p.tex.extend(bytemuck::cast::<_, [u8; 8]>(uv));
                        }
                    }
                    p.idx.extend(i.to_le_bytes());
                }
            }
            if !p.idx.is_empty() {
                out.push(p);
            }
        }
        out
    }
}

/// Samples that a straight line between their neighbours does not give anyway.
fn needed<const N: usize>(v: &[[f32; N]], tolerance: f32) -> Vec<usize> {
    let mut keep = vec![0];
    let mut a = 0;
    while a + 1 < v.len() {
        let fits = |b: usize| {
            (a + 1..b).all(|i| {
                let k = (i - a) as f32 / (b - a) as f32;
                (0..N).all(|c| (v[a][c] + (v[b][c] - v[a][c]) * k - v[i][c]).abs() <= tolerance)
            })
        };
        let mut b = a + 1;
        while b + 1 < v.len() && b - a < 120 && fits(b + 1) {
            b += 1;
        }
        keep.push(b);
        a = b;
    }
    keep
}

/// The file, and what of the animation the format cannot hold.
pub fn export(pass: &Pass, ids: &[&String], whole: bool) -> Result<(Vec<u8>, Vec<String>)> {
    let doc = pass.doc;
    let mut bin: Vec<u8> = vec![];
    let (mut accessors, mut meshes, mut lights, mut cameras) = (vec![], vec![], vec![], vec![]);
    let mut materials = vec![];
    let mut material_index = BTreeMap::new();
    let used: BTreeSet<String> = ids.iter().map(|id| Ok([doc.object(id)?.material.clone()].into_iter().chain(inspect::slots(&pass.object(id)?.1)).flatten()))
        .collect::<Result<Vec<_>>>()?.into_iter().flatten().collect();
    let mut views: Vec<Value> = vec![];
    let mut images = vec![];
    let shown: Vec<_> = doc.materials.iter().filter(|(k, _)| used.contains(*k))
        .map(|(k, m)| (k, m, m.texture.as_ref().and_then(|t| pass.image(t.strip_prefix("image:")?)))).collect();
    let made: Vec<_> = shown.par_iter().map(|(_, m, own)| pictures(own.clone(), m)).collect::<Result<_>>()?;
    for ((k, m, _), made) in shown.into_iter().zip(made) {
        let mut v = material(k, m)?;
        for (kind, png) in made {
            let slot = json!({"index": images.len()});
            let pbr = &mut v["pbrMetallicRoughness"];
            match kind {
                "color" => {
                    pbr["baseColorTexture"] = slot;
                    // The picture already contains the colours of a built-in texture.
                    if !m.texture.as_ref().is_some_and(|t| t.starts_with("image:")) {
                        pbr["baseColorFactor"] = json!([1.0, 1.0, 1.0, m.opacity]);
                    }
                }
                "rough" => {
                    pbr["metallicRoughnessTexture"] = slot;
                    pbr["metallicFactor"] = json!(1.0);
                    pbr["roughnessFactor"] = json!(1.0);
                }
                _ => v["normalTexture"] = slot,
            }
            images.push(json!({"bufferView": views.len(), "mimeType": "image/png", "name": format!("{k}_{kind}")}));
            views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": png.len()}));
            bin.extend(png);
            bin.resize(bin.len().next_multiple_of(4), 0);
        }
        material_index.insert(k.clone(), materials.len());
        materials.push(v);
    }
    // Everything exported plus the groups above it.
    let chosen: HashSet<&String> = ids.iter().copied().collect();
    let mut keep: Vec<&String> = vec![];
    for (id, o) in &doc.objects {
        if chosen.contains(id) || (whole && doc.shown(id) && matches!(o.kind, Kind::Light(_) | Kind::Camera(_))) {
            keep.push(id);
        }
    }
    let bones = |id: &&String| doc.objects[*id].rig.iter().filter_map(|b| doc.objects.get_key_value(&b.id)).map(|x| x.0).collect::<Vec<_>>();
    let joints: Vec<&String> = keep.iter().flat_map(bones).collect();
    keep.extend(joints);
    let extra: Vec<&String> = keep.iter().flat_map(|i| ancestors(pass, i)).collect();
    keep.extend(extra);
    keep.sort();
    keep.dedup();
    let index: HashMap<&String, usize> = keep.iter().enumerate().map(|(i, k)| (*k, i + 1)).collect();

    let mut push = |bin: &mut Vec<u8>, data: &[u8], target: u32| {
        views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": data.len()}));
        // Only vertex data has a target.
        if target > 0 {
            views.last_mut().unwrap()["target"] = json!(target);
        }
        bin.extend(data);
        views.len() - 1
    };
    let inside = |p: &String| index.contains_key(p);
    let mut skins = vec![];
    let mut nodes = vec![json!({"name": "Velune", "rotation": [-std::f64::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2],
        "children": keep.iter().filter(|k| doc.objects[**k].parent.as_ref().is_none_or(|p| !index.contains_key(p))).map(|k| index[k]).collect::<Vec<_>>()})];
    let mut below: HashMap<&String, Vec<usize>> = HashMap::new();
    for id in &keep {
        if let Some(p) = &doc.objects[*id].parent {
            below.entry(p).or_default().push(index[id]);
        }
    }
    // Objects with the same shape and look share one mesh in the file. All of them are prepared on all cores.
    let mut jobs: Vec<Job> = vec![];
    let mut known: HashMap<(u64, Option<&String>, [u64; 3]), usize> = HashMap::new();
    let mut job_of: HashMap<&String, usize> = HashMap::new();
    for id in ids {
        let o = &doc.objects[*id];
        let (key, mesh) = pass.object(id)?;
        let (key, skin) = pass.skin(id, key, &mesh)?.map_or((key, None), |(k, s)| (k, Some(s)));
        let looks: Vec<_> = inspect::slots(&mesh).into_iter().map(|slot| (slot.clone(), slot.or(o.material.clone()))).collect();
        let textured = looks.iter().any(|l| l.1.as_ref().and_then(|k| doc.materials.get(k)).is_some_and(|m| m.texture.is_some()));
        // Only textures care how large the object is.
        let stretch = if textured { pass.world(id)?.to_scale_rotation_translation().0.abs() } else { DVec3::ONE };
        let n = *known.entry((key, o.material.as_ref(), stretch.to_array().map(f64::to_bits))).or_insert_with(|| {
            jobs.push(Job { mesh, skin, looks, stretch });
            jobs.len() - 1
        });
        job_of.insert(id, n);
    }
    let mut parts: Vec<Option<Vec<Part>>> = crate::mesh::each(jobs.len(), jobs.iter().map(|j| j.mesh.faces.len() * 4).sum(), |i| Some(jobs[i].parts(doc)));
    let mut placed: Vec<Option<usize>> = vec![None; jobs.len()];
    for id in &keep {
        let o = &doc.objects[*id];
        let m = DMat4::from(local(pass, id, &inside)?);
        let mut node = json!({"name": o.name, "extras": {"velune_id": id}});
        if m != DMat4::IDENTITY {
            node["matrix"] = json!(m.to_cols_array());
        }
        if let Some(children) = below.get(id) {
            node["children"] = json!(children);
        }
        match &o.kind {
            Kind::Mesh { .. } if chosen.contains(id) => {
                let job = job_of[id];
                let mut prims = vec![];
                for Part { look, pos, nor, tex, idx, hold, lo, hi } in parts[job].take().unwrap_or_default() {
                    let (vp, vn, vi) = (push(&mut bin, &pos, 34962), push(&mut bin, &nor, 34962), push(&mut bin, &idx, 34963));
                    let a = accessors.len();
                    accessors.push(json!({"bufferView": vp, "componentType": 5126, "count": pos.len() / 12, "type": "VEC3",
                        "min": lo.to_array(), "max": hi.to_array()}));
                    accessors.push(json!({"bufferView": vn, "componentType": 5126, "count": nor.len() / 12, "type": "VEC3"}));
                    accessors.push(json!({"bufferView": vi, "componentType": 5125, "count": idx.len() / 4, "type": "SCALAR"}));
                    let mut p = json!({"attributes": {"POSITION": a, "NORMAL": a + 1}, "indices": a + 2});
                    if !tex.is_empty() {
                        let vt = push(&mut bin, &tex, 34962);
                        p["attributes"]["TEXCOORD_0"] = json!(accessors.len());
                        accessors.push(json!({"bufferView": vt, "componentType": 5126, "count": tex.len() / 8, "type": "VEC2"}));
                    }
                    if !hold[0].is_empty() {
                        for (k, name) in ["JOINTS_0", "WEIGHTS_0"].iter().enumerate() {
                            let v = push(&mut bin, &hold[k], 34962);
                            p["attributes"][name] = json!(accessors.len());
                            accessors.push(json!({"bufferView": v, "componentType": 5121, "normalized": k == 1, "count": hold[k].len() / 4, "type": "VEC4"}));
                        }
                    }
                    if let Some(i) = look.and_then(|k| material_index.get(&k).copied()) {
                        p["material"] = json!(i);
                    }
                    prims.push(p);
                }
                if !prims.is_empty() {
                    placed[job] = Some(meshes.len());
                    meshes.push(json!({"name": o.name, "primitives": prims}));
                }
                if let Some(mesh) = placed[job] {
                    node["mesh"] = json!(mesh);
                    if !o.rig.is_empty() {
                        let rest = o.rig.iter().flat_map(|b| DMat4::from(crate::rig::matrix(&b.bind).inverse()).as_mat4().to_cols_array());
                        let v = push(&mut bin, &rest.flat_map(f32::to_le_bytes).collect::<Vec<_>>(), 0);
                        node["skin"] = json!(skins.len());
                        skins.push(json!({"joints": o.rig.iter().map(|b| index[&b.id]).collect::<Vec<_>>(), "inverseBindMatrices": accessors.len()}));
                        accessors.push(json!({"bufferView": v, "componentType": 5126, "count": o.rig.len(), "type": "MAT4"}));
                    }
                }
            }
            Kind::Light(l) => {
                let kind = match l.light {
                    LightKind::Sun => "directional",
                    LightKind::Point => "point",
                    LightKind::Spot => "spot",
                };
                let mut v = json!({"name": o.name, "type": kind, "color": linear(&l.color)?, "intensity": l.intensity});
                if l.light == LightKind::Spot {
                    v["spot"] = json!({"outerConeAngle": (l.angle / 2.0).to_radians().clamp(0.01, 1.57)});
                }
                node["extensions"] = json!({"KHR_lights_punctual": {"light": lights.len()}});
                lights.push(v);
            }
            Kind::Camera(c) => {
                node["camera"] = json!(cameras.len());
                cameras.push(json!({"name": o.name, "type": "perspective", "perspective": {"yfov": c.fov.to_radians(), "znear": 0.01}}));
            }
            _ => {}
        }
        nodes.push(node);
    }
    let mut notes = vec![];
    let animations = if doc.timeline.duration > 0.0 { animate(pass, &keep, &index, &mut nodes, &mut bin, &mut views, &mut accessors, &mut notes)? } else { vec![] };
    let mut g = json!({"asset": {"version": "2.0", "generator": "Velune"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": nodes,
        "buffers": [{"byteLength": bin.len()}], "bufferViews": views, "accessors": accessors, "meshes": meshes});
    // glTF forbids empty arrays.
    let textures: Vec<_> = (0..images.len()).map(|i| json!({"source": i, "sampler": 0})).collect();
    if !images.is_empty() {
        g["samplers"] = json!([{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}]);
    }
    for (k, v) in [("materials", materials), ("cameras", cameras), ("images", images), ("textures", textures), ("skins", skins), ("animations", animations)] {
        if !v.is_empty() {
            g[k] = json!(v);
        }
    }
    let mut ext = vec![];
    if !lights.is_empty() {
        g["extensions"] = json!({"KHR_lights_punctual": {"lights": lights}});
        ext.push("KHR_lights_punctual");
    }
    let any = |f: fn(&Material) -> bool| doc.materials.iter().any(|(k, m)| used.contains(k) && f(m));
    if any(|m| m.emissive_strength > 0.0) {
        ext.push("KHR_materials_emissive_strength");
    }
    if any(|m| m.clearcoat > 0.0) {
        ext.push("KHR_materials_clearcoat");
    }
    if any(|m| m.transmission > 0.0) {
        ext.push("KHR_materials_transmission");
    }
    if !ext.is_empty() {
        g["extensionsUsed"] = json!(ext);
    }
    let mut text = serde_json::to_vec(&g)?;
    text.resize(text.len().next_multiple_of(4), b' ');
    let total = 12 + 8 + text.len() + 8 + bin.len();
    let total = u32::try_from(total).context("the scene is too large for one GLB file (4 GB)")?;
    let mut out = b"glTF".to_vec();
    out.extend(2u32.to_le_bytes());
    out.extend(total.to_le_bytes());
    for (data, kind) in [(&text, b"JSON"), (&bin, b"BIN\0")] {
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(kind);
        out.extend(data);
    }
    Ok((out, notes))
}

/// One clip with everything that moves, sampled at the frame rate and thinned out.
#[allow(clippy::too_many_arguments)]
fn animate(
    pass: &Pass, keep: &[&String], index: &HashMap<&String, usize>, nodes: &mut [Value], bin: &mut Vec<u8>, views: &mut Vec<Value>,
    accessors: &mut Vec<Value>, notes: &mut Vec<String>,
) -> Result<Vec<Value>> {
    let line = &pass.doc.timeline;
    let count = line.frames().min(20_000);
    let mut paths: Vec<Vec<(Vec3, Quat, Vec3)>> = vec![vec![]; keep.len()];
    for f in 0..count {
        let now = anim::at(pass.doc, pass.evaluator(), f as f64 / line.fps as f64)?;
        let p = pass.evaluator().pass(&now)?;
        for (path, id) in paths.iter_mut().zip(keep) {
            let (s, r, t) = local(&p, id, &|p| index.contains_key(p))?.to_scale_rotation_translation();
            let mut r = r.as_quat().normalize();
            // The short way round between samples.
            if path.last().is_some_and(|x| x.1.dot(r) < 0.0) {
                r = -r;
            }
            // Hidden is shrunk to nothing: every viewer understands that.
            path.push((t.as_vec3(), r, if now.objects[*id].visible { s.as_vec3() } else { Vec3::ZERO }));
        }
    }
    let mut write = |data: Vec<u8>, kind: &str, limits: Option<f32>| {
        let size = if kind == "SCALAR" { 4 } else if kind == "VEC3" { 12 } else { 16 };
        let mut a = json!({"bufferView": views.len(), "componentType": 5126, "count": data.len() / size, "type": kind});
        if let Some(end) = limits {
            (a["min"], a["max"]) = (json!([0.0]), json!([end]));
        }
        views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": data.len()}));
        bin.extend(data);
        accessors.push(a);
        accessors.len() - 1
    };
    let (mut channels, mut samplers) = (vec![], vec![]);
    let mut add = |node: usize, path: &str, values: Vec<Vec<f32>>, at: Vec<usize>| {
        let time = |i: usize| i as f32 / line.fps as f32;
        let input = write(at.iter().flat_map(|&i| time(i).to_le_bytes()).collect(), "SCALAR", at.last().map(|&i| time(i)));
        let kind = if path == "rotation" { "VEC4" } else { "VEC3" };
        let output = write(at.iter().flat_map(|&i| values[i].iter().flat_map(|x| x.to_le_bytes())).collect(), kind, None);
        channels.push(json!({"sampler": samplers.len(), "target": {"node": node, "path": path}}));
        samplers.push(json!({"input": input, "output": output}));
    };
    for (path, id) in paths.iter().zip(keep) {
        let still = |same: &dyn Fn(&(Vec3, Quat, Vec3)) -> bool| path.iter().all(same);
        let (t0, r0, s0) = path[0];
        let moves = [!still(&|p| p.0 == t0), !still(&|p| p.1 == r0), !still(&|p| p.2 == s0)];
        if !moves.contains(&true) {
            continue;
        }
        let i = index[id];
        nodes[i].as_object_mut().unwrap().shift_remove("matrix");
        (nodes[i]["translation"], nodes[i]["rotation"], nodes[i]["scale"]) = (json!(t0.to_array()), json!(r0.to_array()), json!(s0.to_array()));
        let size = path.iter().map(|p| p.0.distance(t0)).fold(0.0, f32::max);
        if moves[0] {
            let v: Vec<[f32; 3]> = path.iter().map(|p| p.0.to_array()).collect();
            add(i, "translation", v.iter().map(|x| x.to_vec()).collect(), needed(&v, size * 2e-4));
        }
        if moves[1] {
            let v: Vec<[f32; 4]> = path.iter().map(|p| p.1.to_array()).collect();
            add(i, "rotation", v.iter().map(|x| x.to_vec()).collect(), needed(&v, 2e-4));
        }
        if moves[2] {
            let v: Vec<[f32; 3]> = path.iter().map(|p| p.2.to_array()).collect();
            add(i, "scale", v.iter().map(|x| x.to_vec()).collect(), needed(&v, 5e-4 * s0.max_element().max(1.0)));
        }
    }
    let other = |k: &String| ["material:", "environment:"].iter().any(|p| k.starts_with(p)) || [".color", ".intensity", ".angle", ".softness", ".fov", ".aperture", ".focus"].iter().any(|s| k.ends_with(s));
    if line.tracks.keys().any(other) {
        notes.push("GLB holds movement and bones; changing colours, light and lenses stay at their first look. Export a video to keep them".into());
    }
    let moving = anim::moving_shapes(pass.doc);
    let shapes: Vec<_> = line.tracks.keys().filter(|k| k.contains('/')).filter_map(|k| anim::owner(k))
        .chain(pass.doc.objects.iter().filter(|(_, o)| o.physics.as_ref().is_some_and(|p| p.acts())).map(|(k, _)| k.as_str())).collect();
    if let Some(id) = shapes.iter().find(|id| pass.doc.subtree(id).iter().any(|k| moving.contains(k))) {
        notes.push(format!("'{id}' changes its geometry over time, which GLB cannot hold; it stays as it is at rest"));
    }
    Ok(if channels.is_empty() { vec![] } else { vec![json!({"name": "Animation", "channels": channels, "samplers": samplers})] })
}

fn ancestors<'a>(pass: &Pass<'a>, id: &str) -> Vec<&'a String> {
    let mut out = vec![];
    let mut at = pass.doc.objects.get(id).and_then(|o| o.parent.as_ref());
    while let Some(p) = at {
        out.push(p);
        at = pass.doc.objects.get(p).and_then(|o| o.parent.as_ref());
    }
    out
}

pub fn import(path: &Path) -> Result<Imported> {
    let (doc, buffers, _) = load(path)?;
    let mut out = Imported::default();
    let mut names = vec![];
    for m in doc.materials() {
        let p = m.pbr_metallic_roughness();
        let [r, g, b, a] = p.base_color_factor();
        let e = m.emissive_factor();
        let name = format!("{}_{}", m.name().unwrap_or("material"), m.index().unwrap_or(0));
        out.materials.insert(
            name.clone(),
            Material {
                color: to_hex([srgb(r), srgb(g), srgb(b)]),
                metallic: p.metallic_factor() as f64,
                roughness: p.roughness_factor() as f64,
                emissive: to_hex(e.map(srgb)),
                emissive_strength: if e == [0.0; 3] { 0.0 } else { 1.0 },
                transmission: m.transmission().map_or(0.0, |t| t.transmission_factor() as f64),
                opacity: if m.alpha_mode() == gltf::material::AlphaMode::Opaque { 1.0 } else { a as f64 },
                ..Default::default()
            },
        );
        names.push(name);
        if p.base_color_texture().is_some() && !out.notes.iter().any(|n| n.starts_with("textures")) {
            out.notes.push("textures are not supported and were left out; materials keep their base colour".into());
        }
    }
    if doc.animations().next().is_some() || doc.skins().next().is_some() {
        out.notes.push("animations and skins were left out".into());
    }
    let scene = doc.default_scene().or(doc.scenes().next()).context("the file has no scene")?;
    let mut todo: Vec<(gltf::Node, Option<usize>)> = scene.nodes().map(|n| (n, None)).collect();
    todo.reverse();
    let up = y_up();
    while let Some((n, parent)) = todo.pop() {
        if out.nodes.len() > 100_000 {
            bail!("too many nodes");
        }
        let m = Mat4::from_cols_array_2d(&n.transform().matrix()).as_dmat4();
        // Change of basis on both sides keeps children and vertices consistent in Z-up.
        let local = up.inverse() * DAffine3::from_mat4(m) * up;
        let mesh = n.mesh().map(|m| read_mesh(&m, &buffers, &names)).transpose()?.filter(|m| !m.faces.is_empty());
        let name = n.name().map_or_else(|| format!("node_{}", n.index()), String::from);
        out.nodes.push(ImportedNode { name, parent, local, mesh });
        let me = out.nodes.len() - 1;
        let children: Vec<_> = n.children().collect();
        todo.extend(children.into_iter().rev().map(|c| (c, Some(me))));
    }
    Ok(out)
}

type Loaded = (gltf::Document, Vec<gltf::buffer::Data>, ());

fn load(path: &Path) -> Result<Loaded> {
    // Images are skipped on purpose: gltf::import would decode them only to be thrown away.
    let g = gltf::Gltf::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let buffers = gltf::import_buffers(&g.document, path.parent(), g.blob)?;
    Ok((g.document, buffers, ()))
}

fn read_mesh(mesh: &gltf::Mesh, buffers: &[gltf::buffer::Data], names: &[String]) -> Result<Mesh> {
    let mut out = Mesh::default();
    for p in mesh.primitives() {
        if p.mode() != gltf::mesh::Mode::Triangles {
            continue;
        }
        let r = p.reader(|b| buffers.get(b.index()).map(|d| &d[..]));
        let base = out.pos.len() as u32;
        let Some(pos) = r.read_positions() else { continue };
        out.pos.extend(pos.map(|p| {
            let p = p.map(|x| x as f64);
            DVec3::new(p[0], -p[2], p[1])
        }));
        let idx: Vec<u32> = match r.read_indices() {
            Some(i) => i.into_u32().map(|i| i + base).collect(),
            None => (base..out.pos.len() as u32).collect(),
        };
        let attr = Arc::new(Attr { material: p.material().index().map(|i| names[i].clone()), ..Default::default() });
        idx.as_chunks::<3>().0.iter().for_each(|t| out.face(*t, &attr));
    }
    out.check()?;
    // glTF splits vertices along hard edges; joining them makes the surface editable again.
    if let Some((a, b)) = out.bounds() {
        out.weld((b - a).length() * 1e-6);
    }
    Ok(out)
}
