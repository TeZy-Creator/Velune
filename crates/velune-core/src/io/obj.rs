//! Wavefront OBJ + MTL. Keeps polygons; groups of faces become objects.
use super::{Imported, ImportedNode, y_up};
use crate::doc::{Material, hex};
use crate::eval::Pass;
use crate::mesh::{Attr, Mesh};
use anyhow::{Context, Result};
use glam::{DAffine3, DVec3};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

pub fn export(pass: &Pass, ids: &[&String], mtl_name: &str) -> Result<(String, String)> {
    let mut o = format!("# Velune\nmtllib {mtl_name}\n");
    let mut used = BTreeSet::new();
    let mut base = 1;
    for id in ids {
        let mut m = (*pass.object(id)?.1).clone();
        m.transform(&(y_up() * pass.world(id)?));
        writeln!(o, "o {id}")?;
        for p in &m.pos {
            writeln!(o, "v {:.7} {:.7} {:.7}", p.x, p.y, p.z)?;
        }
        let own = pass.doc.object(id)?.material.clone();
        let mut current = None;
        for f in &m.faces {
            let mat = f.attr.material.clone().or(own.clone()).filter(|k| pass.doc.materials.contains_key(k)).unwrap_or("default".into());
            if current.as_ref() != Some(&mat) {
                writeln!(o, "usemtl {mat}")?;
                used.insert(mat.clone());
                current = Some(mat);
            }
            o.push('f');
            f.v.iter().try_for_each(|v| write!(o, " {}", v + base))?;
            o.push('\n');
        }
        base += m.pos.len() as u32;
    }
    let mut t = String::new();
    for k in used {
        let m = pass.doc.materials.get(&k).cloned().unwrap_or_default();
        let ([r, g, b], [er, eg, eb], s) = (hex(&m.color)?, hex(&m.emissive)?, m.emissive_strength);
        writeln!(t, "newmtl {k}\nKd {r:.4} {g:.4} {b:.4}\nKe {:.4} {:.4} {:.4}", er * s, eg * s, eb * s)?;
        writeln!(t, "d {}\nPm {}\nPr {}\nNs {:.1}\n", m.opacity, m.metallic, m.roughness, (1.0 - m.roughness).powi(2) * 1000.0)?;
    }
    Ok((o, t))
}

fn read_mtl(text: &str, out: &mut Imported) {
    let mut name = String::new();
    for l in text.lines() {
        let mut w = l.split_whitespace();
        let key = w.next().unwrap_or("");
        if key == "newmtl" {
            name = w.collect::<Vec<_>>().join(" ");
            out.materials.insert(name.clone(), Material::default());
            continue;
        }
        let Some(m) = out.materials.get_mut(&name) else { continue };
        let v: Vec<f64> = w.filter_map(|x| x.parse().ok()).collect();
        let unit = v.first().map(|x: &f64| x.clamp(0.0, 1.0));
        match (key, unit, v.as_slice()) {
            ("Kd", _, [r, g, b]) => m.color = to_hex([*r, *g, *b]),
            ("d", Some(x), _) => m.opacity = x,
            ("Pm", Some(x), _) => m.metallic = x,
            ("Pr", Some(x), _) => m.roughness = x,
            _ => {}
        }
    }
}

pub fn to_hex(c: [f64; 3]) -> String {
    let b = c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{:02x}{:02x}{:02x}", b[0], b[1], b[2])
}

pub fn import(text: &str, dir: Option<&Path>) -> Result<Imported> {
    let mut out = Imported::default();
    let mut pos: Vec<DVec3> = vec![];
    let mut attr: Arc<Attr> = Default::default();
    let mut parts: Vec<(String, Mesh)> = vec![("mesh".into(), Mesh::default())];
    let back = y_up().inverse();
    for (n, l) in text.lines().enumerate() {
        let mut w = l.split_whitespace();
        let at = || format!("line {}", n + 1);
        match w.next().unwrap_or("") {
            "v" => {
                let v: Vec<f64> = w.take(3).map(str::parse).collect::<Result<_, _>>().with_context(at)?;
                pos.push(back.transform_point3(DVec3::from_slice(v.get(..3).with_context(at)?)));
            }
            "f" => {
                let mut f = vec![];
                for x in w {
                    let i: i64 = x.split('/').next().unwrap_or("").parse().with_context(at)?;
                    let i = if i < 0 { pos.len() as i64 + i } else { i - 1 };
                    f.push(u32::try_from(i).ok().filter(|i| (*i as usize) < pos.len()).with_context(at)?);
                }
                if f.len() >= 3 {
                    parts.last_mut().unwrap().1.face(f, &attr);
                }
            }
            k @ ("o" | "g") => {
                let name = w.collect::<Vec<_>>().join(" ");
                // "o" and "g" often come together; an empty part just gets renamed.
                if parts.last().unwrap().1.faces.is_empty() {
                    parts.last_mut().unwrap().0 = name;
                } else if k == "o" || parts.len() == 1 {
                    parts.push((name, Mesh::default()));
                }
            }
            "usemtl" => {
                let name = w.collect::<Vec<_>>().join(" ");
                out.materials.entry(name.clone()).or_default();
                attr = Arc::new(Attr { material: Some(name), ..Default::default() });
            }
            "mtllib" => {
                let name = w.collect::<Vec<_>>().join(" ");
                // Only a plain file name beside the model: a model file must not reach elsewhere.
                let safe = Path::new(&name).components().count() == 1 && !name.contains("..");
                match dir.filter(|_| safe).map(|d| std::fs::read_to_string(d.join(&name))) {
                    Some(Ok(t)) => read_mtl(&t, &mut out),
                    _ => out.notes.push(format!("material file '{name}' could not be read")),
                }
            }
            _ => {}
        }
    }
    for (name, mut m) in parts.into_iter().filter(|p| !p.1.faces.is_empty()) {
        m.pos = pos.clone();
        m.clean();
        out.nodes.push(ImportedNode { name, parent: None, local: DAffine3::IDENTITY, mesh: Some(m) });
    }
    Ok(out)
}
