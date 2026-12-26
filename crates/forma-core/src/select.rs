//! Semantic selections: described by meaning, resolved against the current geometry.
use crate::mesh::{Edge, Mesh, ring};
use anyhow::{Result, bail};
use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

/// Picks faces, edges or vertices. All given conditions must hold; an empty selection means everything.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Select {
    /// Faces carrying this tag, e.g. "extrude1.cap". A trailing * matches a prefix: "bevel2.*".
    pub tag: Option<String>,
    /// Outermost faces on one side of the shape: top(+z) bottom(-z) right(+x) left(-x) back(+y) front(-y).
    pub side: Option<Side>,
    /// Faces whose normal points this way, within `angle` degrees.
    pub normal: Option<[f64; 3]>,
    /// Tolerance in degrees for `normal`. Default 10.
    pub angle: Option<f64>,
    /// Faces painted with this material id.
    pub material: Option<String>,
    /// Explicit face indices. They shift when an earlier node changes: prefer tag/side/normal.
    pub faces: Option<Vec<u32>>,
    /// Explicit edges as vertex pairs.
    pub edges: Option<Vec<[u32; 2]>>,
    /// Explicit vertex indices.
    pub verts: Option<Vec<u32>>,
    /// Element centre inside this box: [[minx,miny,minz],[maxx,maxy,maxz]] in object space.
    pub within: Option<[[f64; 3]; 2]>,
    /// Edges where the surface turns by at least this many degrees.
    pub sharper_than: Option<f64>,
    /// Edges parallel to this direction, e.g. [0,0,1] for vertical edges.
    pub along: Option<[f64; 3]>,
    /// Only the outline of the selected faces, not the edges between them.
    pub rim: bool,
    /// Invert the face conditions.
    pub invert: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
    Front,
    Back,
}

impl Side {
    pub fn dir(self) -> DVec3 {
        match self {
            Side::Top => DVec3::Z,
            Side::Bottom => DVec3::NEG_Z,
            Side::Right => DVec3::X,
            Side::Left => DVec3::NEG_X,
            Side::Back => DVec3::Y,
            Side::Front => DVec3::NEG_Y,
        }
    }
}

impl Select {
    fn inside(&self, p: DVec3) -> bool {
        self.within.is_none_or(|[a, b]| p.cmpge(DVec3::from(a) - 1e-9).all() && p.cmple(DVec3::from(b) + 1e-9).all())
    }

    /// True for faces matching the face-level conditions; `within` is left to the caller's element.
    fn face_mask(&self, m: &Mesh) -> Vec<bool> {
        let extreme = self.side.map(|s| {
            let d = s.dir();
            let far = |f: &crate::mesh::Face| m.center(f).dot(d);
            let facing = |f: &crate::mesh::Face| m.normal(f).dot(d) > 0.5;
            let max = m.faces.iter().filter(|f| facing(f)).map(far).fold(f64::MIN, f64::max);
            let size = m.bounds().map_or(1.0, |(a, b)| (b - a).length());
            (d, max - size * 1e-4)
        });
        let ids: Option<HashSet<u32>> = self.faces.as_ref().map(|f| f.iter().copied().collect());
        let cos = self.angle.unwrap_or(10.0).to_radians().cos() - 1e-9;
        m.faces
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let hit = ids.as_ref().is_none_or(|s| s.contains(&(i as u32)))
                    && self.tag.as_ref().is_none_or(|t| match t.strip_suffix('*') {
                        Some(p) => f.attr.tags.iter().any(|x| x.starts_with(p)),
                        None => f.attr.tags.contains(t),
                    })
                    && self.material.as_ref().is_none_or(|x| f.attr.material.as_ref() == Some(x))
                    && self.normal.is_none_or(|n| m.normal(f).dot(DVec3::from(n).normalize_or_zero()) >= cos)
                    && extreme.is_none_or(|(d, min)| m.normal(f).dot(d) > 0.5 && m.center(f).dot(d) >= min);
                hit != self.invert
            })
            .collect()
    }

    pub fn faces(&self, m: &Mesh) -> Result<Vec<u32>> {
        let mask = self.face_mask(m);
        let out: Vec<u32> =
            (0..m.faces.len()).filter(|&i| mask[i] && self.inside(m.center(&m.faces[i]))).map(|i| i as u32).collect();
        if out.is_empty() { self.nothing("faces", m) } else { Ok(out) }
    }

    pub fn edges(&self, m: &Mesh) -> Result<Vec<Edge>> {
        let mask = self.face_mask(m);
        let ids: Option<HashSet<Edge>> =
            self.edges.as_ref().map(|e| e.iter().map(|e| crate::mesh::edge(e[0], e[1])).collect());
        let normals: Vec<DVec3> = m.faces.iter().map(|f| m.normal(f)).collect();
        let mut out: Vec<Edge> = m
            .edges()
            .into_iter()
            .filter(|(e, f)| {
                let hits = f.iter().filter(|&&f| mask[f as usize]).count();
                let (a, b) = (m.pos[e.0 as usize], m.pos[e.1 as usize]);
                hits > 0
                    && (!self.rim || hits < f.len() || f.len() == 1)
                    && ids.as_ref().is_none_or(|s| s.contains(e))
                    && self.inside((a + b) / 2.0)
                    && self.sharper_than.is_none_or(|d| {
                        f.len() != 2
                            || normals[f[0] as usize].dot(normals[f[1] as usize]) <= d.to_radians().cos() + 1e-9
                    })
                    && self.along.is_none_or(|d| {
                        (b - a).normalize_or_zero().dot(DVec3::from(d).normalize_or_zero()).abs() > 0.99
                    })
            })
            .map(|(e, _)| e)
            .collect();
        out.sort_unstable(); // HashMap order would make results differ between runs
        if out.is_empty() { self.nothing("edges", m) } else { Ok(out) }
    }

    pub fn verts(&self, m: &Mesh) -> Result<Vec<u32>> {
        let edge_level = self.edges.is_some() || self.sharper_than.is_some() || self.along.is_some() || self.rim;
        let pool: BTreeSet<u32> = if edge_level {
            Select { within: None, ..self.clone() }.edges(m)?.into_iter().flat_map(|e| [e.0, e.1]).collect()
        } else {
            let mask = self.face_mask(m);
            m.faces.iter().zip(mask).filter(|(_, k)| *k).flat_map(|(f, _)| ring(&f.v).map(|e| e.0)).collect()
        };
        let ids: Option<HashSet<u32>> = self.verts.as_ref().map(|v| v.iter().copied().collect());
        let out: Vec<u32> = pool
            .into_iter()
            .filter(|&v| ids.as_ref().is_none_or(|s| s.contains(&v)) && self.inside(m.pos[v as usize]))
            .collect();
        if out.is_empty() { self.nothing("vertices", m) } else { Ok(out) }
    }

    fn nothing<T>(&self, what: &str, m: &Mesh) -> Result<T> {
        let tags: BTreeSet<&String> = m.faces.iter().flat_map(|f| &f.attr.tags).collect();
        let shown: Vec<_> = tags.iter().take(24).map(|t| t.as_str()).collect();
        bail!(
            "selection {} matched no {what} ({} faces, {} vertices; tags here: {})",
            serde_json::to_string(&strip_nulls(serde_json::to_value(self)?))?,
            m.faces.len(),
            m.pos.len(),
            if shown.is_empty() { "none".into() } else { shown.join(", ") }
        )
    }
}

pub fn strip_nulls(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(o) => o
            .into_iter()
            .filter(|(_, v)| !v.is_null() && *v != serde_json::Value::Bool(false))
            .map(|(k, v)| (k, strip_nulls(v)))
            .collect(),
        v => v,
    }
}
