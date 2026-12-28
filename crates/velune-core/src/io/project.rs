//! The .velune file: readable JSON with the document, its raw meshes and the commands that made it.
use super::image;
use crate::doc::Document;
use crate::eval::Evaluator;
use crate::mesh::{Attr, Face, Mesh};
use crate::session::Actor;
use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use glam::DVec3;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

const VERSION: u32 = 1;

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub by: Actor,
    pub label: String,
    pub time: u64,
    pub commands: Vec<Value>,
}

#[derive(Serialize, Deserialize)]
pub struct File {
    /// Version of the format. The program was called FORMA at first, and so was this.
    #[serde(alias = "forma")]
    pub velune: u32,
    pub document: Document,
    /// Document before the first recorded command; empty for projects started from scratch.
    #[serde(default)]
    pub base: Document,
    #[serde(default)]
    pub history: Vec<Record>,
    #[serde(default)]
    meshes: BTreeMap<String, Raw>,
    /// PNG, base64.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    images: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
struct Raw {
    positions: Vec<f64>,
    faces: Vec<Vec<u32>>,
    /// Distinct face attributes and which one each face uses.
    attrs: Vec<(BTreeSet<String>, Option<String>)>,
    face_attrs: Vec<u32>,
}

impl Raw {
    fn new(m: &Mesh) -> Raw {
        let mut index: std::collections::HashMap<&Attr, u32> = Default::default();
        let mut attrs = vec![];
        let mut face_attrs = vec![];
        for f in &m.faces {
            face_attrs.push(*index.entry(&f.attr).or_insert_with(|| {
                attrs.push((f.attr.tags.clone(), f.attr.material.clone()));
                attrs.len() as u32 - 1
            }));
        }
        Raw {
            positions: m.pos.iter().flat_map(|p| p.to_array()).collect(),
            faces: m.faces.iter().map(|f| f.v.to_vec()).collect(),
            attrs,
            face_attrs,
        }
    }

    fn mesh(self) -> Result<Mesh> {
        let attrs: Vec<_> = self.attrs.into_iter().map(|(tags, material)| Arc::new(Attr { tags, material })).collect();
        if !self.positions.len().is_multiple_of(3) || self.faces.len() != self.face_attrs.len() {
            bail!("a stored mesh is damaged");
        }
        let faces = self.faces.into_iter().zip(self.face_attrs);
        let m = Mesh {
            pos: self.positions.as_chunks::<3>().0.iter().map(|p| DVec3::from(*p)).collect(),
            faces: faces
                .map(|(v, a)| Ok(Face { v: v.into(), attr: attrs.get(a as usize).context("a stored mesh is damaged")?.clone() }))
                .collect::<Result<_>>()?,
            clean: false,
        };
        m.check()?;
        Ok(m)
    }
}

pub fn save(path: &Path, doc: &Document, base: &Document, history: Vec<Record>, ev: &Evaluator) -> Result<()> {
    let mut file = File { velune: VERSION, document: doc.clone(), base: base.clone(), history, meshes: BTreeMap::new(), images: BTreeMap::new() };
    // Only the meshes and pictures that the document or its history mentions.
    let text = serde_json::to_string(&file)?;
    for (k, m) in ev.store.lock().unwrap().iter().filter(|(k, _)| text.contains(k.as_str())) {
        file.meshes.insert(k.clone(), Raw::new(m));
    }
    for (k, i) in ev.images.lock().unwrap().iter().filter(|(k, _)| text.contains(k.as_str())) {
        file.images.insert(k.clone(), BASE64_STANDARD.encode(image::png(image::SIZE, image::SIZE, i)?));
    }
    super::write(path, &serde_json::to_vec(&file)?, true)
}

pub fn load(path: &Path, ev: &Evaluator) -> Result<File> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    read(&bytes, ev).with_context(|| format!("cannot open {}", path.display()))
}

pub fn read(bytes: &[u8], ev: &Evaluator) -> Result<File> {
    let head: Value = serde_json::from_slice(bytes).context("this is not a Velune project")?;
    match head.get("velune").or(head.get("forma")).and_then(Value::as_u64) {
        Some(v) if v <= VERSION as u64 => {}
        Some(v) => bail!("this project was made by a newer Velune (format {v})"),
        None => bail!("this is not a Velune project"),
    }
    let mut file: File = serde_json::from_value(head).context("the project file is damaged")?;
    for (id, raw) in std::mem::take(&mut file.meshes) {
        // Stored under the name the file uses, which old documents refer to.
        let mesh = raw.mesh()?;
        ev.store.lock().unwrap().insert(id, Arc::new(mesh));
    }
    for (id, data) in std::mem::take(&mut file.images) {
        let png = BASE64_STANDARD.decode(data).context("a stored picture is damaged")?;
        ev.images.lock().unwrap().insert(id, Arc::new(image::from_png(&png)?));
    }
    Ok(file)
}
