//! Turns recipes into meshes. Results are cached by content, so undo, previews and
//! unchanged upstream nodes cost nothing.
use crate::doc::{Document, Kind, Node, Object};
use crate::expr::{self, Params};
use crate::geom;
use crate::mesh::Mesh;
use crate::op::{Op, Space};
use crate::rig::{self, Skin};
use anyhow::{Context, Result, anyhow, bail};
use glam::{DAffine3, DMat3, DVec3};
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

/// Cached vertices kept before the least recently used results are dropped (~1 GB worst case).
const CACHE_VERTS: usize = 8_000_000;

#[derive(Default)]
pub struct Evaluator {
    cache: Mutex<Cache>,
    /// Baked and imported geometry by content id. Append-only, so documents can refer to it safely.
    pub store: Mutex<HashMap<String, Arc<Mesh>>>,
    /// Pictures used by materials, by content id: 512 x 512 RGBA.
    pub images: Mutex<HashMap<String, Arc<Vec<u8>>>>,
    /// Extent of a mesh under a rotation and scale; asked for constantly, slow to compute for dense meshes.
    extents: Mutex<HashMap<(u64, [u64; 9]), Option<Extent>>>,
    closed: Mutex<HashMap<u64, bool>>,
    skins: Mutex<HashMap<u64, Skin>>,
}

pub type Extent = (DVec3, DVec3);

#[derive(Default)]
struct Cache {
    map: HashMap<u64, (Arc<Mesh>, u64)>,
    tick: u64,
    verts: usize,
}

/// One evaluation pass over a fixed document.
pub struct Pass<'a> {
    pub doc: &'a Document,
    pub params: Params,
    ev: &'a Evaluator,
    /// Objects being evaluated, to catch objects that use each other.
    stack: std::cell::RefCell<Vec<String>>,
    worlds: std::cell::RefCell<HashMap<String, DAffine3>>,
    /// Results of this pass by object.
    known: std::cell::RefCell<HashMap<String, (u64, Arc<Mesh>)>>,
}

fn hash(parts: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

impl Evaluator {
    pub fn pass<'a>(&'a self, doc: &'a Document) -> Result<Pass<'a>> {
        Ok(Pass { doc, params: expr::eval_params(&doc.params)?, ev: self, stack: Default::default(), worlds: Default::default(), known: Default::default() })
    }

    /// Stores raw geometry and returns the id a `stored` node refers to it by.
    pub fn put(&self, mesh: Mesh) -> String {
        let mut h = DefaultHasher::new();
        for p in &mesh.pos {
            p.to_array().map(f64::to_bits).hash(&mut h);
        }
        for f in &mesh.faces {
            (&f.v, &f.attr).hash(&mut h);
        }
        let id = format!("m{:016x}", h.finish());
        self.store.lock().unwrap().entry(id.clone()).or_insert_with(|| Arc::new(mesh));
        id
    }

    fn cached(&self, key: u64, make: impl FnOnce() -> Result<Mesh>) -> Result<Arc<Mesh>> {
        {
            let c = &mut *self.cache.lock().unwrap();
            c.tick += 1;
            if let Some((m, used)) = c.map.get_mut(&key) {
                *used = c.tick;
                return Ok(m.clone());
            }
        }
        let m = Arc::new(make()?);
        let c = &mut *self.cache.lock().unwrap();
        c.verts += m.pos.len();
        c.map.insert(key, (m.clone(), c.tick));
        while c.verts > CACHE_VERTS && c.map.len() > 1 {
            let old = *c.map.iter().min_by_key(|(_, (_, used))| used).unwrap().0;
            c.verts -= c.map.remove(&old).unwrap().0.pos.len();
        }
        Ok(m)
    }
}

fn corner((min, max): Extent, at: &str) -> Result<DVec3> {
    let mut p = (min + max) / 2.0;
    for part in at.split('-').filter(|p| *p != "center") {
        match part {
            "top" => p.z = max.z,
            "bottom" => p.z = min.z,
            "right" => p.x = max.x,
            "left" => p.x = min.x,
            "back" => p.y = max.y,
            "front" => p.y = min.y,
            _ => bail!("unknown anchor '{part}' (use center top bottom left right front back, or tag:NAME)"),
        }
    }
    Ok(p)
}

/// Fills the cache for a whole document on all cores. Errors are left for the real evaluation to report.
pub fn warm(ev: &Evaluator, doc: &Document) {
    let ids: Vec<&String> = doc.objects.iter().filter(|(_, o)| matches!(o.kind, Kind::Mesh { .. })).map(|(k, _)| k).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8).min(ids.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let Ok(pass) = ev.pass(doc) else { return };
                while let Some(id) = ids.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let _ = pass.object(id);
                }
            });
        }
    });
}

pub fn nodes(o: &Object) -> Result<(&[Node], &str)> {
    match &o.kind {
        Kind::Mesh { nodes, output } => Ok((nodes, output)),
        _ => bail!("'{}' is not a mesh object", o.name),
    }
}

impl<'a> Pass<'a> {
    pub fn evaluator(&self) -> &'a Evaluator {
        self.ev
    }

    pub fn image(&self, id: &str) -> Option<Arc<Vec<u8>>> {
        self.ev.images.lock().unwrap().get(id).cloned()
    }

    /// Object space to world space.
    pub fn world(&self, id: &str) -> Result<DAffine3> {
        if let Some(m) = self.worlds.borrow().get(id) {
            return Ok(*m);
        }
        let tag = format!("place of {id}");
        if self.stack.borrow().contains(&tag) {
            bail!("circular placement: {} -> {tag}", self.stack.borrow().join(" -> "));
        }
        self.stack.borrow_mut().push(tag);
        let m = self.compute_world(id).with_context(|| format!("placing '{id}'"));
        self.stack.borrow_mut().pop();
        self.worlds.borrow_mut().insert(id.into(), *m.as_ref().map_err(|e| anyhow!("{e:#}"))?);
        m
    }

    fn compute_world(&self, id: &str) -> Result<DAffine3> {
        let o = self.doc.object(id)?;
        let mut m = o.transform.matrix(&self.params)?;
        if let Some(p) = &o.parent {
            m = self.world(p)? * m;
        }
        if let Some(a) = &o.attach {
            let own = match (&o.kind, a.at.strip_prefix("tag:")) {
                (Kind::Mesh { .. }, Some(tag)) => m.transform_point3(self.tag_center(id, tag)?),
                (Kind::Mesh { .. }, None) => match self.extent(id, m)? {
                    Some(e) => corner(e, &a.at)?,
                    None => m.translation,
                },
                _ => m.translation,
            };
            let goal = self.anchor(&a.to)? + crate::doc::get3(&a.offset, &self.params)?;
            m.translation += (goal - own) * a.mask();
        }
        Ok(m)
    }

    /// Whether a mesh, given with its key, is a closed solid.
    pub fn closed(&self, (key, mesh): &(u64, Arc<Mesh>)) -> bool {
        let known = self.ev.closed.lock().unwrap().get(key).copied();
        known.unwrap_or_else(|| {
            let c = mesh.is_closed();
            self.ev.closed.lock().unwrap().insert(*key, c);
            c
        })
    }

    /// Bounding box of a mesh object under a matrix.
    pub fn extent(&self, id: &str, m: DAffine3) -> Result<Option<Extent>> {
        let (key, mesh) = self.object(id)?;
        let key = (key, m.matrix3.to_cols_array().map(f64::to_bits));
        let cached = self.ev.extents.lock().unwrap().get(&key).copied();
        let e = cached.unwrap_or_else(|| {
            let turn: DMat3 = m.matrix3;
            let e = mesh.pos.iter().map(|&p| turn * p).map(|p| (p, p)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
            let mut all = self.ev.extents.lock().unwrap();
            if all.len() > 20_000 {
                all.clear();
            }
            all.insert(key, e);
            e
        });
        Ok(e.map(|(a, b)| (a + m.translation, b + m.translation)))
    }

    fn tag_center(&self, id: &str, tag: &str) -> Result<DVec3> {
        let (_, m) = self.object(id)?;
        let sel = crate::select::Select { tag: Some(tag.into()), ..Default::default() };
        let (mut sum, mut total) = (DVec3::ZERO, 0.0);
        for f in sel.faces(&m)?.iter().map(|&f| &m.faces[f as usize]) {
            let w = m.area_vec(f).length();
            sum += m.center(f) * w;
            total += w;
        }
        Ok(sum / total)
    }

    /// World position of an anchor.
    pub fn anchor(&self, a: &crate::doc::Anchor) -> Result<DVec3> {
        if let Some(p) = a.point {
            return Ok(p.into());
        }
        let id = a.object.as_deref().context("an anchor needs \"object\" or \"point\"")?;
        if let Some(tag) = a.at.strip_prefix("tag:") {
            return Ok(self.world(id)?.transform_point3(self.tag_center(id, tag)?));
        }
        // Lights, cameras and empty groups have a position but no extent.
        match crate::inspect::world_bounds(self, id)? {
            Some(e) => corner(e, &a.at),
            None => Ok(self.world(id)?.translation),
        }
    }

    pub fn op(&self, n: &Node) -> Result<Op> {
        let v = expr::resolve(&Value::Object(n.op.clone()), &self.params).with_context(|| format!("node '{}'", n.id))?;
        serde_json::from_value(v).map_err(|e| anyhow!("node '{}' ({}): {e}", n.id, n.op_name()))
    }

    /// Final geometry of an object in its own space, and its content key.
    pub fn object(&self, id: &str) -> Result<(u64, Arc<Mesh>)> {
        if let Some(r) = self.known.borrow().get(id) {
            return Ok(r.clone());
        }
        let r = self.node(id, nodes(self.doc.object(id)?)?.1)?;
        self.known.borrow_mut().insert(id.into(), r.clone());
        Ok(r)
    }

    /// Takes over results that cannot differ in this pass.
    pub fn know(&self, shapes: &HashMap<String, (u64, Arc<Mesh>)>) {
        self.known.borrow_mut().extend(shapes.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    /// Bone weights of a rigged object, with a key for mesh and weights together.
    pub fn skin(&self, id: &str, key: u64, mesh: &Mesh) -> Result<Option<(u64, Skin)>> {
        let rig = &self.doc.object(id)?.rig;
        if rig.is_empty() {
            return Ok(None);
        }
        let place = |b: &crate::doc::Bone| (b.bind.map(f64::to_bits), b.tails.iter().map(|t| t.map(f64::to_bits)).collect::<Vec<_>>());
        let key = hash(("skin", key, rig.iter().map(place).collect::<Vec<_>>()));
        if let Some(s) = self.ev.skins.lock().unwrap().get(&key) {
            return Ok(Some((key, s.clone())));
        }
        let s: Skin = Arc::new(rig::weights(mesh, rig));
        let mut all = self.ev.skins.lock().unwrap();
        if all.len() > 2000 {
            all.clear();
        }
        all.insert(key, s.clone());
        Ok(Some((key, s)))
    }

    /// Geometry at one node of an object's recipe.
    pub fn node(&self, object: &str, node: &str) -> Result<(u64, Arc<Mesh>)> {
        let tag = format!("{object}/{node}");
        if self.stack.borrow().contains(&tag) {
            bail!("circular geometry: {} -> {tag}", self.stack.borrow().join(" -> "));
        }
        self.stack.borrow_mut().push(tag);
        let r = self.run(object, node).with_context(|| format!("object '{object}'"));
        self.stack.borrow_mut().pop();
        r
    }

    fn run(&self, object: &str, id: &str) -> Result<(u64, Arc<Mesh>)> {
        let (nodes, _) = nodes(self.doc.object(object)?)?;
        let n = nodes.iter().find(|n| n.id == id).ok_or_else(|| {
            anyhow!("no node '{id}' (nodes: {})", nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(", "))
        })?;
        if !n.enabled {
            return match n.inputs.first() {
                Some(i) => self.node(object, i),
                None => Ok((0, Arc::new(Mesh::default()))),
            };
        }
        let op = self.op(n)?;
        let (min, max) = op.arity();
        if !(min..=max).contains(&n.inputs.len()) {
            bail!("node '{id}' ({}) needs {min}{} inputs, has {}", n.op_name(), if max > min { "+" } else { "" }, n.inputs.len());
        }
        match &op {
            Op::Object { object: other, space } => {
                let (key, mesh) = self.object(other)?;
                let m = match space {
                    Space::Local => DAffine3::IDENTITY,
                    Space::World => self.world(object)?.inverse() * self.world(other)?,
                };
                let bits = m.to_cols_array().map(f64::to_bits);
                let material = self.doc.object(other)?.material.clone();
                let key = hash(("object", key, bits, &material));
                let mesh = self.ev.cached(key, || {
                    let mut out = (*mesh).clone();
                    out.transform(&m);
                    // The copy keeps the look of its source where the source has its own material.
                    if material.is_some() {
                        geom::default_material(&mut out, &material);
                    }
                    Ok(out)
                })?;
                Ok((key, mesh))
            }
            Op::Stored { mesh } => {
                let m = self.ev.store.lock().unwrap().get(mesh).cloned();
                Ok((hash(("stored", mesh)), m.ok_or_else(|| anyhow!("stored mesh '{mesh}' is missing"))?))
            }
            _ => {
                let inputs = n.inputs.iter().map(|i| self.node(object, i)).collect::<Result<Vec<_>>>()?;
                let keys: Vec<u64> = inputs.iter().map(|i| i.0).collect();
                // The id is part of the key because it names the tags.
                let key = hash((id, serde_json::to_string(&op)?, keys));
                let meshes: Vec<_> = inputs.into_iter().map(|i| i.1).collect();
                let mesh = self.ev.cached(key, || {
                    let m = geom::run(&op, id, &meshes).with_context(|| format!("node '{id}' ({})", n.op_name()))?;
                    m.check().with_context(|| format!("node '{id}' produced a broken mesh"))?;
                    Ok(m)
                })?;
                Ok((key, mesh))
            }
        }
    }
}
