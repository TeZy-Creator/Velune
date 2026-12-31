//! Turns recipes into meshes. Results are cached by content, so undo, previews and
//! unchanged upstream nodes cost nothing.
use crate::doc::{Document, Kind, Node, Object};
use crate::expr::{self, Params};
use crate::geom;
use crate::mesh::Mesh;
use crate::op::{BoolMode, Op, Space};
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
    facts: Mutex<HashMap<u64, Arc<Facts>>>,
    /// Mesh keys of objects seen before, by their address. The object is kept, so an address stays unique.
    seen: Mutex<rustc_hash::FxHashMap<usize, Seen>>,
    skins: Mutex<HashMap<u64, Skin>>,
    /// The last few runs of physics.
    pub(crate) sims: Mutex<Vec<Arc<crate::sim::Sim>>>,
}

pub type Extent = (DVec3, DVec3);

/// What is worth knowing about a mesh once and for all.
#[derive(Default)]
pub struct Facts {
    pub closed: bool,
    pub volume: f64,
    pub issues: Vec<Value>,
}

struct Seen {
    _object: Arc<Object>,
    /// Fingerprint of the parameters it was made with, if its recipe has expressions.
    params: Option<u64>,
    key: u64,
}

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
    /// Fingerprint of the parameters.
    print: u64,
}

fn hash(parts: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

impl Evaluator {
    pub fn pass<'a>(&'a self, doc: &'a Document) -> Result<Pass<'a>> {
        let params = expr::eval_params(&doc.params)?;
        let print = hash(params.iter().map(|(k, v)| (k, v.to_bits())).collect::<Vec<_>>());
        Ok(Pass { doc, params, print, ev: self, stack: Default::default(), worlds: Default::default(), known: Default::default() })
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

    fn find(&self, key: u64) -> Option<Arc<Mesh>> {
        let c = &mut *self.cache.lock().unwrap();
        c.tick += 1;
        let (m, used) = c.map.get_mut(&key)?;
        *used = c.tick;
        Some(m.clone())
    }

    pub(crate) fn cached(&self, key: u64, make: impl FnOnce() -> Result<Mesh>) -> Result<Arc<Mesh>> {
        if let Some(m) = self.find(key) {
            return Ok(m);
        }
        let m = Arc::new(make()?);
        let c = &mut *self.cache.lock().unwrap();
        c.verts += m.pos.len();
        c.map.insert(key, (m.clone(), c.tick));
        if c.verts > CACHE_VERTS {
            // A quarter at once: looking for the oldest one by one would take longer than the work it saves.
            let mut age: Vec<(u64, u64)> = c.map.iter().map(|(k, (_, used))| (*used, *k)).collect();
            age.sort_unstable();
            for (_, old) in age.iter().filter(|a| a.1 != key) {
                if c.verts <= CACHE_VERTS / 4 * 3 {
                    break;
                }
                c.verts -= c.map.remove(old).unwrap().0.pos.len();
            }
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

/// Fills the cache for a document on `cores` cores, looking only at what differs from `old` when it is the same project.
/// With `facts` also what agents are told about new meshes. Errors are left for the real evaluation to report.
pub fn warm(ev: &Evaluator, doc: &Document, old: Option<&Document>, facts: bool, cores: usize) {
    let same = |id: &str, o: &Arc<Object>| old.is_some_and(|d| d.params == doc.params && d.objects.get(id).is_some_and(|x| Arc::ptr_eq(x, o)));
    let ids: Vec<&String> = doc.objects.iter().filter(|(k, o)| matches!(o.kind, Kind::Mesh { .. }) && !same(k, o)).map(|(k, _)| k).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = cores.min(8).min(ids.len());
    let work = || {
        let Ok(pass) = ev.pass(doc) else { return };
        while let Some(id) = ids.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            if let (Ok(found), true) = (pass.object(id), facts) {
                pass.facts(&found);
            }
        }
    };
    std::thread::scope(|s| {
        (1..threads).for_each(|_| drop(s.spawn(work)));
        work();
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
        if let Some(m) = self.doc.moment.as_ref().and_then(|m| m.place(id)) {
            return Ok(m);
        }
        if self.doc.objects.get(id).is_some_and(|o| o.parent.is_none() && o.attach.is_none()) {
            let m = self.compute_world(id).with_context(|| format!("placing '{id}'"))?;
            self.worlds.borrow_mut().insert(id.into(), m);
            return Ok(m);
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
        // Cloth and liquids go their own way: what they were attached to only counted at the start.
        if let Some(a) = o.attach.as_ref().filter(|_| self.doc.moment.as_ref().is_none_or(|m| !m.holds(id))) {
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

    /// Closedness, volume and problems of a mesh, given with its key.
    pub fn facts(&self, (key, mesh): &(u64, Arc<Mesh>)) -> Arc<Facts> {
        if let Some(f) = self.ev.facts.lock().unwrap().get(key) {
            return f.clone();
        }
        let look = || (mesh.volume(), crate::inspect::mesh_issues(mesh));
        let (volume, issues) = if mesh.faces.len() < crate::mesh::CHUNK { look() } else { rayon::join(|| mesh.volume(), || crate::inspect::mesh_issues(mesh)) };
        let f = Arc::new(Facts { closed: mesh.clean || mesh.is_closed(), volume, issues });
        let mut all = self.ev.facts.lock().unwrap();
        if all.len() > 50_000 {
            all.clear();
        }
        all.insert(*key, f.clone());
        f
    }

    /// Whether a mesh, given with its key, is a closed solid.
    pub fn closed(&self, (key, mesh): &(u64, Arc<Mesh>)) -> bool {
        // Cheaper than all facts, and playing an animation needs nothing else.
        mesh.clean || self.ev.facts.lock().unwrap().get(key).map(|f| f.closed).unwrap_or_else(|| {
            let known = self.ev.closed.lock().unwrap().get(key).copied();
            known.unwrap_or_else(|| {
                let c = mesh.is_closed();
                self.ev.closed.lock().unwrap().insert(*key, c);
                c
            })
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

    /// (step, input) of a cut and of the cuts it follows directly. Just its own inputs if picked face numbers
    /// further down depend on the exact order of faces.
    fn chain<'n>(&self, nodes: &'n [Node], n: &'n Node) -> Vec<(&'n str, &'n str)> {
        let own = |n: &'n Node| n.inputs.iter().map(move |i| (n.id.as_str(), i.as_str()));
        let mut out: Vec<_> = own(n).collect();
        let cut = |n: &Node| n.enabled && n.op_name() == "boolean" && n.inputs.len() > 1 && n.op.get("mode").is_some_and(|m| m == "difference");
        let numbered = |v: &Value| ["faces", "edges", "verts"].iter().any(|k| v.get(k).is_some_and(|x| !x.is_null()));
        if nodes.iter().any(|n| n.op.values().any(numbered)) {
            return out;
        }
        while let Some(before) = out.first().and_then(|(_, i)| nodes.iter().find(|x| x.id == *i)).filter(|b| cut(b)) {
            if out.len() > 2000 {
                break;
            }
            out.splice(0..1, own(before));
        }
        out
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
        if let Some(r) = self.doc.moment.as_ref().and_then(|m| m.shape(self.ev, id, || self.world(id))) {
            let r = r?;
            self.known.borrow_mut().insert(id.into(), r.clone());
            return Ok(r);
        }
        let o = self.doc.object(id)?;
        let at = Arc::as_ptr(o) as usize;
        let key = self.ev.seen.lock().unwrap().get(&at).filter(|s| s.params.is_none_or(|p| p == self.print)).map(|s| s.key);
        let r = match key.and_then(|k| Some((k, self.ev.find(k)?))) {
            Some(r) => r,
            None => {
                let (all, output) = nodes(o)?;
                let r = self.node(id, output)?;
                // The shape of another object, or stored geometry, can change or vanish behind an unchanged recipe.
                if !all.iter().any(|n| matches!(n.op_name(), "object" | "stored")) {
                    fn computed(v: &Value) -> bool {
                        match v {
                            Value::String(s) => s.contains(['=', '{']),
                            Value::Array(a) => a.iter().any(computed),
                            Value::Object(o) => o.values().any(computed),
                            _ => false,
                        }
                    }
                    let params = all.iter().any(|n| n.op.values().any(computed)).then_some(self.print);
                    let mut seen = self.ev.seen.lock().unwrap();
                    if seen.len() > 100_000 {
                        seen.clear();
                    }
                    seen.insert(at, Seen { _object: o.clone(), params, key: r.0 });
                }
                r
            }
        };
        self.known.borrow_mut().insert(id.into(), r.clone());
        Ok(r)
    }

    /// Takes over results that cannot differ in this pass.
    pub fn know(&self, shapes: &HashMap<String, (u64, Arc<Mesh>)>) {
        self.known.borrow_mut().extend(shapes.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    /// Bone weights of a rigged object, with a key for mesh and weights together.
    pub fn skin(&self, id: &str, key: u64, mesh: &Mesh) -> Result<Option<(u64, Skin)>> {
        if let Some(shards) = self.doc.moment.as_ref().and_then(|m| m.shards(id)) {
            return Ok(Some(shards));
        }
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
            Op::Boolean { mode: BoolMode::Difference } if self.chain(nodes, n).len() > n.inputs.len() => {
                // Cuts after cuts are one cut with all tools; the states in between are only made when asked for.
                let chain = self.chain(nodes, n);
                let inputs = chain.iter().map(|(_, i)| self.node(object, i)).collect::<Result<Vec<_>>>()?;
                let names: Vec<&str> = chain.iter().map(|c| c.0).collect();
                let key = hash(("cuts", &names, inputs.iter().map(|i| i.0).collect::<Vec<_>>()));
                let meshes: Vec<_> = inputs.into_iter().map(|i| i.1).collect();
                let mesh = self.ev.cached(key, || {
                    let m = geom::boolean(&names, &meshes, BoolMode::Difference).with_context(|| format!("node '{id}' (boolean)"))?;
                    m.check().with_context(|| format!("node '{id}' produced a broken mesh"))?;
                    Ok(m)
                })?;
                Ok((key, mesh))
            }
            Op::Sculpt { strokes } if strokes.len() > 1 => {
                // While somebody sculpts, only the last strokes are new: go on from the longest part that is known.
                let (before, input) = self.node(object, &n.inputs[0])?;
                let mut h = DefaultHasher::new();
                ("strokes", before).hash(&mut h);
                let keys = strokes.iter().map(|s| { serde_json::to_string(s)?.hash(&mut h); Ok(h.finish()) }).collect::<Result<Vec<u64>>>()?;
                let mesh = self.ev.cached(keys[keys.len() - 1], || {
                    let known = (0..keys.len() - 1).rev().find_map(|i| Some((i + 1, self.ev.find(keys[i])?)));
                    let (done, from) = known.unwrap_or((0, input));
                    let m = geom::run(&Op::Sculpt { strokes: strokes[done..].to_vec() }, id, &[from]).with_context(|| format!("node '{id}' (sculpt)"))?;
                    m.check().with_context(|| format!("node '{id}' produced a broken mesh"))?;
                    Ok(m)
                })?;
                Ok((keys[keys.len() - 1], mesh))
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
