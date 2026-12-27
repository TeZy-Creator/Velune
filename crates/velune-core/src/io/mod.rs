//! Project files and exchange formats. Inside Velune is Z-up metres; each format gets its own convention.
mod gltf;
pub mod image;
mod obj;
pub mod project;
mod stl;

use crate::command::unique_id;
use crate::doc::{Document, Kind, Material};
use crate::eval::{Evaluator, Pass};
use crate::mesh::Mesh;
use anyhow::{Context, Result, bail};
use glam::{DAffine3, DMat3, DVec3};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Z-up to Y-up (glTF, OBJ).
fn y_up() -> DAffine3 {
    DAffine3::from_mat3(DMat3::from_cols(DVec3::X, DVec3::NEG_Z, DVec3::Y))
}

/// What a file contains, before it becomes commands.
#[derive(Default)]
pub struct Imported {
    pub materials: BTreeMap<String, Material>,
    /// Parents come before their children.
    pub nodes: Vec<ImportedNode>,
    pub notes: Vec<String>,
}

pub struct ImportedNode {
    pub name: String,
    pub parent: Option<usize>,
    pub local: DAffine3,
    pub mesh: Option<Mesh>,
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Turns a file into ordinary commands, so that an import is a transaction like any other.
pub fn import(path: &Path, name: Option<String>, doc: &Document, ev: &Evaluator) -> Result<(Vec<Value>, Vec<String>)> {
    let read = || std::fs::read(path).with_context(|| format!("cannot read {}", path.display()));
    let file = match extension(path).as_str() {
        "glb" | "gltf" => gltf::import(path)?,
        "obj" => obj::import(&String::from_utf8_lossy(&read()?), path.parent())?,
        "stl" => stl::import(&read()?)?,
        e => bail!("cannot import .{e}; supported: glb gltf obj stl"),
    };
    if !file.nodes.iter().any(|n| n.mesh.is_some()) {
        bail!("{} contains no polygons", path.display());
    }
    let name = name.unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into());
    let mut commands = vec![];
    let mut material_ids = BTreeMap::new();
    for (k, m) in &file.materials {
        let id = unique_id(&format!("{name}_{k}"), |s| {
            doc.materials.contains_key(s) || material_ids.values().any(|v| v == s)
        });
        commands.push(json!({"cmd": "set_material", "id": id, "set": m}));
        material_ids.insert(k.clone(), id);
    }
    let mut ids: Vec<String> = vec![];
    let root = unique_id(&name, |s| doc.objects.contains_key(s));
    let single = file.nodes.len() == 1;
    if !single {
        commands.push(json!({"cmd": "add_object", "kind": "group", "id": root, "name": name}));
    }
    for n in file.nodes {
        let id = if single {
            root.clone()
        } else {
            unique_id(&format!("{root}_{}", n.name), |s| doc.objects.contains_key(s) || s == root || ids.iter().any(|i| i == s))
        };
        let (s, r, t) = n.local.to_scale_rotation_translation();
        let mut c = json!({"cmd": "add_object", "id": id, "name": if single { &name } else { &n.name },
            "position": crate::doc::num3(t), "rotation": crate::doc::num3(crate::doc::to_euler(r)), "scale": crate::doc::num3(s)});
        if !single {
            c["parent"] = json!(n.parent.map_or(&root, |p| &ids[p]));
        }
        match n.mesh {
            Some(mut m) => {
                for f in &mut m.faces {
                    if let Some(id) = f.attr.material.as_ref().and_then(|k| material_ids.get(k)) {
                        std::sync::Arc::make_mut(&mut f.attr).material = Some(id.clone());
                    }
                }
                m.clean();
                m.check()?;
                c["nodes"] = json!([{"op": "stored", "mesh": ev.put(m)}]);
            }
            None => c["kind"] = json!("group"),
        }
        commands.push(c);
        ids.push(id);
    }
    Ok((commands, file.notes))
}

pub fn export(path: &Path, pass: &Pass, only: Option<&[String]>) -> Result<Value> {
    let mut ids: Vec<&String> = vec![];
    for (id, o) in &pass.doc.objects {
        let chosen = match only {
            Some(list) => {
                list.iter().try_for_each(|o| pass.doc.object(o).map(|_| ()))?;
                list.iter().any(|l| pass.doc.subtree(l).contains(id))
            }
            None => pass.doc.shown(id),
        };
        if chosen && matches!(o.kind, Kind::Mesh { .. }) {
            pass.object(id)?; // fail before writing anything
            ids.push(id);
        }
    }
    if ids.is_empty() {
        bail!("nothing to export: no visible mesh objects");
    }
    let mut notes = vec![];
    let (bytes, units) = match extension(path).as_str() {
        "glb" => {
            let (b, n) = gltf::export(pass, &ids, only.is_none())?;
            notes = n;
            (b, "metres, Y up")
        }
        "obj" => {
            let mtl = path.with_extension("mtl");
            let (o, m) = obj::export(pass, &ids, &mtl.file_name().unwrap_or_default().to_string_lossy())?;
            write(&mtl, m.as_bytes(), false)?;
            (o.into_bytes(), "metres, Y up, polygons kept")
        }
        "stl" => (stl::export(pass, &ids)?, "millimetres, Z up"),
        e => bail!("cannot export .{e}; supported: glb obj stl"),
    };
    write(path, &bytes, false)?;
    let mut v = json!({"status": "exported", "path": path, "bytes": bytes.len(), "objects": ids, "units": units});
    // Whoever exports everything knows what that is.
    if ids.len() > 40 {
        v["objects"] = json!(ids.len());
    }
    if !notes.is_empty() {
        v["notes"] = json!(notes);
    }
    Ok(v)
}

/// Writes beside the target first, so that a crash never leaves half a file. `safe` also waits until the disk has it,
/// for what cannot be made again.
pub fn write(path: &Path, bytes: &[u8], safe: bool) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let go = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        if safe {
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)
    };
    go().with_context(|| format!("cannot write {}", path.display()))
}
