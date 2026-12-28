//! The library: ready-made pieces. Each is a few ordinary objects, so everything about it stays editable.
use crate::command::{self, NodeSpec};
use crate::doc::Document;
use crate::eval::Evaluator;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// Commands that build a piece in an empty project, standing on the origin and facing -Y.
#[derive(Deserialize)]
pub struct Piece {
    pub name: String,
    /// Name in Spanish.
    pub es: String,
    pub kind: String,
    #[serde(default)]
    materials: Map<String, Value>,
    /// Fields of `add_object`.
    parts: Vec<NodeSpec>,
    /// Commands to run after that.
    #[serde(default)]
    then: Vec<Value>,
}

static ALL: LazyLock<Vec<(String, Piece)>> = LazyLock::new(|| {
    let all: Map<String, Value> = serde_json::from_str(include_str!("pieces.json")).expect("pieces.json");
    all.into_iter().map(|(id, p)| (id, serde_json::from_value(p).expect("a piece"))).collect()
});

pub fn names() -> String {
    ALL.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(" ")
}

/// What the UI shows: [{id, name, es, kind}].
pub fn list() -> Value {
    ALL.iter().map(|(id, p)| json!({"id": id, "name": p.name, "es": p.es, "kind": p.kind})).collect()
}

/// The piece and a project with nothing else in it.
pub fn build(id: &str, ev: &Evaluator) -> Result<(&'static Piece, Document)> {
    let (_, p) = ALL.iter().find(|p| p.0 == id).with_context(|| format!("no piece '{id}' in the library (pieces: {})", names()))?;
    let mut doc = Document::default();
    let materials = p.materials.iter().map(|(id, set)| json!({"cmd": "set_material", "id": id, "set": set}));
    let parts = p.parts.iter().map(|o| {
        let mut o = o.clone();
        o.insert("cmd".into(), "add_object".into());
        o.into()
    });
    for c in materials.chain(parts).chain(p.then.iter().cloned()) {
        command::apply(&mut doc, ev, command::parse(&c)?).with_context(|| format!("piece {id}: {c}"))?;
    }
    Ok((p, doc))
}
