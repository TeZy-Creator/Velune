//! Every change to a document is one of these commands, whoever makes it.
use crate::anim::{self, Ease, Motion};
use crate::doc::*;
use crate::effect::Effect;
use crate::eval::{Evaluator, Pass};
use crate::{look, pieces};
use crate::mesh::Mesh;
use crate::sim::{Body, Physics};
use anyhow::{Context, Result, anyhow, bail};
use glam::{DAffine3, DMat3, DQuat, DVec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// A recipe step: {"op": "...", ...params, "id"?: name, "inputs"?: [node ids], "enabled"?: bool}.
/// Without inputs a step takes the previous step's result.
pub type NodeSpec = Map<String, Value>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NewKind {
    #[default]
    Mesh,
    Group,
    Light,
    Camera,
    Effect,
}

fn up() -> [f64; 3] {
    [0.0, 0.0, 1.0]
}
fn zero() -> Num3 {
    num3(DVec3::ZERO)
}
fn ones() -> [f64; 3] {
    [1.0; 3]
}
fn one() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Create a mesh, group, light, camera or effect (fire, rain…: "kind":"effect","effect":{"effect":"fire"}). The id defaults to a slug of the name.
    AddObject {
        name: Option<String>,
        id: Option<String>,
        #[serde(default)]
        kind: NewKind,
        /// Recipe steps in order; the last one is the result.
        #[serde(default)]
        nodes: Vec<NodeSpec>,
        parent: Option<String>,
        position: Option<Num3>,
        rotation: Option<Num3>,
        scale: Option<Num3>,
        /// Aim a light or camera at this world point.
        look_at: Option<[f64; 3]>,
        material: Option<String>,
        light: Option<Light>,
        camera: Option<Camera>,
        effect: Option<Effect>,
    },
    /// Add a ready-made piece from the library, in real size, standing on its position and facing -Y: {"cmd":"add_piece","piece":"chair","position":[0,1,0],"rotation":[0,0,180]}. Its parts get ids like chair_seat and stay editable; its materials are shared by all copies.
    AddPiece {
        piece: String,
        id: Option<String>,
        name: Option<String>,
        parent: Option<String>,
        position: Option<Num3>,
        rotation: Option<Num3>,
        scale: Option<Num3>,
    },
    /// Change any given property of an object. An empty string clears parent or material. Reparenting keeps the object where it is.
    UpdateObject {
        id: String,
        name: Option<String>,
        parent: Option<String>,
        /// Also ends an attachment made by `place`.
        position: Option<Num3>,
        /// End an attachment made by `place`, staying where it is.
        #[serde(default)]
        detach: bool,
        rotation: Option<Num3>,
        scale: Option<Num3>,
        look_at: Option<[f64; 3]>,
        visible: Option<bool>,
        /// Only people can set or change this.
        locked: Option<bool>,
        material: Option<String>,
        light: Option<Light>,
        camera: Option<Camera>,
        effect: Option<Effect>,
        /// Node whose result is the object's geometry.
        output: Option<String>,
    },
    /// Delete objects with everything parented to them.
    DeleteObjects { ids: Vec<String> },
    /// Copy an object with its children. `linked` copies follow later changes to the original's geometry. With count > 1 each copy is offset once more.
    Duplicate {
        id: String,
        new_id: Option<String>,
        #[serde(default)]
        linked: bool,
        #[serde(default)]
        offset: [f64; 3],
        #[serde(default = "one")]
        count: u32,
    },
    /// Move, turn and scale objects relative to where they are now. Translation and rotation use world axes, scale the object's own axes.
    TransformObjects {
        ids: Vec<String>,
        #[serde(default)]
        translate: [f64; 3],
        /// Degrees about `axis`.
        #[serde(default)]
        angle: f64,
        #[serde(default = "up")]
        axis: [f64; 3],
        #[serde(default = "ones")]
        scale: [f64; 3],
        /// World point to turn and scale about. Default: each object's own origin.
        pivot: Option<[f64; 3]>,
    },
    /// Attach an object: its anchor lands on a target anchor and stays there when the target changes. The reliable way to make parts touch. (Groups and fixed points: placed once.)
    Place {
        id: String,
        /// Anchor on the moved object, e.g. "bottom".
        #[serde(default = "center")]
        at: String,
        to: Anchor,
        #[serde(default = "zero")]
        offset: Num3,
        /// Only along these axes, e.g. "z".
        axes: Option<String>,
    },
    /// Run commands `count` times. In them the variable works in "=expressions", and in ids and names as "{i}" or "{i+1}".
    Repeat {
        /// Variable name, e.g. "i"; counts 0, 1, 2…
        #[serde(rename = "for")]
        var: String,
        count: Num,
        commands: Vec<Value>,
    },
    /// Insert a recipe step after `after` (default: at the end). Later steps are rewired to it.
    AddNode { object: String, node: NodeSpec, after: Option<String> },
    /// Change parameters of a step; null removes one. `inputs` and `enabled` can be set too.
    UpdateNode { object: String, node: String, set: NodeSpec },
    /// Remove a step; what used it takes its first input instead.
    RemoveNode { object: String, node: String },
    /// Replace the recipe by its resulting mesh. Loses the editable steps.
    Bake { object: String },
    /// Create or change a material: {"preset": "oak"}, single properties, or a preset with changes. {"image": "C:/picture.png"} uses a picture.
    SetMaterial { id: String, set: NodeSpec },
    /// Delete a material that nothing uses.
    DeleteMaterial { id: String },
    /// Define a parameter: a number, or an "=expression" using other parameters.
    SetParam { name: String, value: Num },
    /// Delete a parameter that nothing uses.
    DeleteParam { name: String },
    /// Change light and atmosphere: {"preset": "sunset"}, single properties, or a preset with changes.
    SetEnvironment { set: NodeSpec },
    /// Change a value over time. target: lamp.position, lamp.position.z, lamp.intensity, door.rotation, cam.look_at (a point or an object id), box/bevel1.width (object/step.parameter), material:glow.emissive_strength, environment:sun_elevation, param:open. No keys and no value removes the animation.
    Animate {
        target: String,
        /// [[time, value], [time, value, ease], …] in seconds; ease says how it gets there: smooth (default), linear, in, out, back, bounce, elastic, hold.
        #[serde(default)]
        keys: Vec<Value>,
        /// Instead of keys: a formula of the time t, e.g. "=20+5*sin(t*360)" or ["=cos(t*90)", "=sin(t*90)", 1].
        value: Option<Value>,
        /// Start again after the last key, for walk cycles and other loops.
        #[serde(default)]
        repeat: bool,
    },
    /// Ready-made motion for one or many objects. It writes ordinary keys.
    Motion {
        ids: Vec<String>,
        motion: Motion,
        #[serde(default)]
        start: f64,
        duration: Option<f64>,
        amount: Option<f64>,
        /// x, y or z.
        axis: Option<char>,
        /// orbit: the point to circle; default: the middle of the scene.
        around: Option<[f64; 3]>,
        /// Each following object starts this much later.
        #[serde(default)]
        stagger: f64,
    },
    /// Go to time t, run commands there (transform_objects, update_object, update_node, set_material, set_environment, set_param) and record what they change as keys.
    Pose { t: f64, commands: Vec<Value>, ease: Option<Ease> },
    /// Length in seconds, frames per second and looping. The length also grows by itself with the keys.
    SetTimeline {
        duration: Option<f64>,
        fps: Option<u32>,
        #[serde(rename = "loop")]
        looped: Option<bool>,
    },
    /// Bind a mesh to joints (groups placed inside it, each parented to the joint before): it bends when they turn. Place all joints first. No bones frees it.
    Rig { id: String, #[serde(default)] bones: Vec<String> },
    /// Let physics move objects while the timeline runs: {"ids":["ball"],"set":{"body":"solid","bounce":0.7}}. body: solid, cloth, liquid, ghost, or fixed to end it. Everything else visible is solid ground by itself.
    Physics { ids: Vec<String>, set: NodeSpec },
    /// Keep objects as physics left them at time t: solids stay there, cloth and liquids become ordinary meshes. Ends their physics.
    Freeze { ids: Vec<String>, t: f64 },
}

/// Categories used by the approval policy, looking inside `repeat`.
pub fn categories(c: &Value) -> Vec<&'static str> {
    match c["cmd"].as_str() {
        Some("delete_objects" | "delete_material" | "delete_param") => vec!["delete"],
        Some("bake" | "freeze") => vec!["bake"],
        Some("repeat" | "pose") => c["commands"].as_array().into_iter().flatten().flat_map(categories).collect(),
        _ => vec![],
    }
}

pub fn parse(v: &Value) -> Result<Command> {
    serde_json::from_value(v.clone()).map_err(|e| anyhow!("{e}"))
}

fn slug(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    let s = s.split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_");
    if s.is_empty() { "object".into() } else { s }
}

/// A free id derived from any text.
pub fn unique_id(text: &str, taken: impl Fn(&str) -> bool) -> String {
    let s = slug(text);
    unique(&s[..s.len().min(56)], taken)
}

fn check_id(id: &str) -> Result<()> {
    let ok = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c));
    if ok { Ok(()) } else { bail!("id '{id}' may only use letters, digits, _ and - (at most 64)") }
}

fn unique(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.into();
    }
    (2..).map(|i| format!("{base}_{i}")).find(|s| !taken(s)).unwrap()
}

fn make_node(mut spec: NodeSpec, nodes: &[Node], previous: Option<&str>) -> Result<Node> {
    let taken = |id: &str| nodes.iter().any(|n| n.id == id);
    let op = spec.get("op").and_then(Value::as_str).context("a node needs an \"op\"")?.to_string();
    let id = match spec.shift_remove("id") {
        Some(v) => {
            let id = v.as_str().context("node id must be text")?.to_string();
            check_id(&id)?;
            if taken(&id) {
                bail!("node id '{id}' is already used in this object");
            }
            id
        }
        None => (1..).map(|i| format!("{op}{i}")).find(|s| !taken(s)).unwrap(),
    };
    let inputs = match spec.shift_remove("inputs") {
        Some(v) => serde_json::from_value(v).context("inputs must be a list of node ids")?,
        None => vec![],
    };
    let enabled = spec.shift_remove("enabled").is_none_or(|v| v != Value::Bool(false));
    let mut n = Node { id, inputs, enabled, op: spec };
    if n.inputs.is_empty() && !is_generator(&op) {
        n.inputs.extend(previous.map(String::from));
    }
    Ok(n)
}

fn is_generator(op: &str) -> bool {
    crate::reference::GENERATORS.contains(&op)
}

fn merge(target: &mut Map<String, Value>, set: NodeSpec) {
    for (k, v) in set {
        if v.is_null() {
            target.shift_remove(&k);
        } else {
            target.insert(k, v);
        }
    }
}

fn mesh_parts(o: &mut Object) -> Result<(&mut Vec<Node>, &mut String)> {
    match &mut o.kind {
        Kind::Mesh { nodes, output } => Ok((nodes, output)),
        _ => bail!("'{}' has no recipe because it is not a mesh", o.name),
    }
}

fn node_index(nodes: &[Node], id: &str) -> Result<usize> {
    nodes.iter().position(|n| n.id == id).ok_or_else(|| {
        anyhow!("no node '{id}' (nodes: {})", nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(", "))
    })
}

/// Sets a transform from a world matrix, keeping untouched "=expressions" out of it.
fn set_world(o: &mut Object, local: DAffine3) {
    let (s, r, t) = local.to_scale_rotation_translation();
    o.transform = Transform { position: num3(t), rotation: num3(to_euler(r)), scale: num3(s) };
}

/// World matrix of a parent, if any.
fn base(pass: &Pass, parent: &Option<String>) -> Result<DAffine3> {
    parent.as_ref().map_or(Ok(DAffine3::IDENTITY), |p| pass.world(p))
}

pub fn aim(doc: &mut Document, ev: &Evaluator, id: &str, target: [f64; 3]) -> Result<()> {
    let pass = ev.pass(doc)?;
    let world = pass.world(id)?;
    let parent = base(&pass, &doc.object(id)?.parent)?;
    let q = look_rotation(DVec3::from(target) - world.translation)?;
    let (_, pq, _) = parent.to_scale_rotation_translation();
    doc.object_mut(id)?.transform.rotation = num3(to_euler(pq.inverse() * q));
    Ok(())
}

/// Ends an attachment without moving the object.
fn loosen(doc: &mut Document, ev: &Evaluator, id: &str) -> Result<()> {
    if doc.object(id)?.attach.is_some() {
        let pass = ev.pass(doc)?;
        let local = base(&pass, &doc.object(id)?.parent)?.inverse() * pass.world(id)?;
        let o = doc.object_mut(id)?;
        o.attach = None;
        o.transform.position = num3(local.translation);
    }
    Ok(())
}

/// A preset name used as a material just works; the material appears in the project.
fn stock(doc: &mut Document, name: Option<&str>) {
    let Some(name) = name.filter(|n| !doc.materials.contains_key(*n)) else { return };
    let mut set = Map::from_iter([("preset".to_string(), json!(name))]);
    if look::expand(look::MATERIALS, &mut set).is_ok()
        && let Ok(m) = serde_json::from_value(Value::Object(set))
    {
        doc.materials.insert(name.into(), m);
    }
}

fn stock_nodes(doc: &mut Document, nodes: &[NodeSpec]) {
    nodes.iter().filter(|n| n.get("op").is_some_and(|o| o == "paint")).for_each(|n| stock(doc, n.get("material").and_then(Value::as_str)));
}

fn check_refs(doc: &Document, parent: &Option<String>, material: &Option<String>) -> Result<()> {
    if let Some(p) = parent {
        doc.object(p).context("parent")?;
    }
    if let Some(m) = material
        && !doc.materials.contains_key(m)
    {
        bail!("no material or preset '{m}'; create it with set_material (presets: {})", look::names(look::MATERIALS));
    }
    Ok(())
}

/// A copy that refers to the copies of its parent, joints and what it is attached to.
fn renamed(o: &Object, names: &BTreeMap<String, String>) -> Object {
    let mut o = o.clone();
    let joints = o.rig.iter_mut().map(|b| &mut b.id);
    for id in o.parent.iter_mut().chain(o.attach.as_mut().and_then(|a| a.to.object.as_mut())).chain(joints) {
        if let Some(n) = names.get(id) {
            id.clone_from(n);
        }
    }
    o
}

/// Applies one command. On error the document may be half changed: callers work on a copy.
pub fn apply(doc: &mut Document, ev: &Evaluator, cmd: Command) -> Result<()> {
    match cmd {
        Command::AddObject { name, id, kind, nodes, parent, position, rotation, scale, look_at, material, light, camera, effect } => {
            stock(doc, material.as_deref());
            stock_nodes(doc, &nodes);
            check_refs(doc, &parent, &material)?;
            let id = match id {
                Some(id) => {
                    check_id(&id)?;
                    if doc.objects.contains_key(&id) {
                        bail!("object id '{id}' is already used");
                    }
                    id
                }
                None => {
                    let base = name.clone().unwrap_or_else(|| {
                        let first = nodes.first().and_then(|n| n.get("op")).and_then(Value::as_str);
                        first.unwrap_or(match kind {
                            NewKind::Mesh => "mesh",
                            NewKind::Group => "group",
                            NewKind::Light => "light",
                            NewKind::Camera => "camera",
                            NewKind::Effect => "effect",
                        }).to_string()
                    });
                    unique_id(&base, |s| doc.objects.contains_key(s))
                }
            };
            let kind = match kind {
                NewKind::Mesh => {
                    if nodes.is_empty() {
                        bail!("a mesh object needs at least one node, e.g. {{\"op\":\"box\",\"size\":[1,1,1]}}");
                    }
                    let mut built: Vec<Node> = vec![];
                    for spec in nodes {
                        let n = make_node(spec, &built, built.last().map(|n| n.id.as_str()))?;
                        built.push(n);
                    }
                    let output = built.last().unwrap().id.clone();
                    Kind::Mesh { nodes: built, output }
                }
                NewKind::Group => Kind::Group,
                NewKind::Light => Kind::Light(light.unwrap_or_default()),
                NewKind::Camera => Kind::Camera(camera.unwrap_or_default()),
                NewKind::Effect => {
                    let e = effect.unwrap_or_default();
                    e.check()?;
                    Kind::Effect(e)
                }
            };
            let d = Transform::default();
            let transform = Transform {
                position: position.unwrap_or(d.position),
                rotation: rotation.unwrap_or(d.rotation),
                scale: scale.unwrap_or(d.scale),
            };
            let name = name.unwrap_or_else(|| id.clone());
            let o = Object { name, parent, transform, visible: true, locked: false, material, attach: None, rig: vec![], physics: None, kind };
            doc.objects.insert(id.clone(), Arc::new(o));
            if let Some(t) = look_at {
                aim(doc, ev, &id, t)?;
            }
        }
        Command::AddPiece { piece, id, name, parent, position, rotation, scale } => {
            let (about, part) = pieces::build(&piece, ev)?;
            let id = match id {
                Some(id) => id,
                None => unique_id(&piece, |s| doc.objects.contains_key(s)),
            };
            let name = name.or_else(|| Some(about.name.clone()));
            apply(doc, ev, Command::AddObject { name, id: Some(id.clone()), kind: NewKind::Group, nodes: vec![], parent, position, rotation, scale, look_at: None, material: None, light: None, camera: None, effect: None })?;
            for (k, m) in part.materials {
                doc.materials.entry(k).or_insert(m);
            }
            // One object needs no group around it.
            if part.objects.len() == 1 {
                let from = part.objects.into_values().next().unwrap();
                let to = doc.object_mut(&id)?;
                (to.kind, to.material) = (from.kind.clone(), from.material.clone());
                return Ok(());
            }
            let mut names: BTreeMap<String, String> = BTreeMap::new();
            for s in part.objects.keys() {
                let base = format!("{id}_{s}");
                check_id(&base)?;
                names.insert(s.clone(), unique(&base, |x| doc.objects.contains_key(x) || names.values().any(|n| n == x)));
            }
            for (from, o) in &part.objects {
                let mut o = renamed(o, &names);
                o.parent = o.parent.or_else(|| Some(id.clone()));
                o.name = from.replace('_', " ");
                doc.objects.insert(names[from].clone(), Arc::new(o));
            }
        }
        Command::UpdateObject {
            id, name, parent, position, detach, rotation, scale, look_at, visible, locked, material, light, camera, effect, output,
        } => {
            doc.object(&id)?;
            let clear = |s: Option<String>| s.map(|s| Some(s).filter(|s| !s.is_empty()));
            let (parent, material) = (clear(parent), clear(material));
            stock(doc, material.as_ref().and_then(|m| m.as_deref()));
            check_refs(doc, &parent.clone().flatten(), &material.clone().flatten())?;
            if let Some(parent) = parent {
                if parent.as_ref().is_some_and(|p| doc.subtree(&id).contains(p)) {
                    bail!("'{id}' cannot be parented to itself or its own child");
                }
                let pass = ev.pass(doc)?;
                let local = base(&pass, &parent)?.inverse() * pass.world(&id)?;
                let o = doc.object_mut(&id)?;
                o.parent = parent;
                set_world(o, local);
            }
            if detach || position.is_some() {
                loosen(doc, ev, &id)?;
            }
            let o = doc.object_mut(&id)?;
            if let Some(v) = name {
                o.name = v;
            }
            if let Some(v) = position {
                o.transform.position = v;
            }
            if let Some(v) = rotation {
                o.transform.rotation = v;
            }
            if let Some(v) = scale {
                o.transform.scale = v;
            }
            if let Some(v) = visible {
                o.visible = v;
            }
            if let Some(v) = locked {
                o.locked = v;
            }
            if let Some(v) = material {
                o.material = v;
            }
            if let Some(v) = light {
                hex(&v.color)?;
                match &mut o.kind {
                    Kind::Light(l) => *l = v,
                    _ => bail!("'{id}' is not a light"),
                }
            }
            if let Some(v) = camera {
                match &mut o.kind {
                    Kind::Camera(c) => *c = v,
                    _ => bail!("'{id}' is not a camera"),
                }
            }
            if let Some(v) = effect {
                v.check()?;
                match &mut o.kind {
                    Kind::Effect(e) => *e = v,
                    _ => bail!("'{id}' is not an effect"),
                }
            }
            if let Some(v) = output {
                let (nodes, out) = mesh_parts(o)?;
                node_index(nodes, &v)?;
                *out = v;
            }
            if let Some(t) = look_at {
                aim(doc, ev, &id, t)?;
            }
        }
        Command::DeleteObjects { ids } => {
            let mut gone = BTreeSet::new();
            for id in &ids {
                doc.object(id)?;
                gone.extend(doc.subtree(id));
            }
            let held = |o: &Object| o.attach.as_ref().and_then(|a| a.to.object.as_ref()).is_some_and(|t| gone.contains(t));
            let left: Vec<String> = doc.objects.iter().filter(|(k, o)| !gone.contains(*k) && held(o)).map(|(k, _)| k.clone()).collect();
            left.iter().try_for_each(|k| loosen(doc, ev, k))?;
            doc.objects.retain(|k, _| !gone.contains(k));
            // Say who still needs it instead of leaving a broken recipe behind.
            for (k, o) in &doc.objects {
                if let Some(r) = references(o).into_iter().find(|r| gone.contains(r)) {
                    bail!("cannot delete '{r}': the recipe of '{k}' uses it. Bake '{k}' or remove that node first");
                }
                if let Some(b) = o.rig.iter().find(|b| gone.contains(&b.id)) {
                    bail!("cannot delete '{}': it is a bone of '{k}'. Free that with rig and no bones first", b.id);
                }
            }
            anim::prune(doc);
        }
        Command::Duplicate { id, new_id, linked, offset, count } => {
            doc.object(&id)?;
            if !(1..=1000).contains(&count) {
                bail!("count must be between 1 and 1000");
            }
            let (params, parent) = {
                let pass = ev.pass(doc)?;
                (pass.params.clone(), base(&pass, &doc.object(&id)?.parent)?)
            };
            let source: Vec<String> = doc.subtree(&id).into_iter().collect();
            for i in 1..=count {
                let mut names: BTreeMap<String, String> = BTreeMap::new();
                for s in &source {
                    let base = match &new_id {
                        Some(n) if *s == id => n.clone(),
                        _ => s.clone(),
                    };
                    check_id(&base)?;
                    let taken = |x: &str| doc.objects.contains_key(x) || names.values().any(|n| n == x);
                    names.insert(s.clone(), unique(&base, taken));
                }
                for (from, to) in &names {
                    let mut o = renamed(doc.object(from)?, &names);
                    if *from == id {
                        let mut t = o.transform.matrix(&params)?;
                        // The offset is given in world axes.
                        t.translation += parent.matrix3.inverse() * (DVec3::from(offset) * i as f64);
                        if offset != [0.0; 3] {
                            o.transform.position = num3(t.translation);
                            if let Some(a) = &mut o.attach {
                                a.offset = num3(get3(&a.offset, &params)? + DVec3::from(offset) * i as f64);
                            }
                        }
                        o.name = if new_id.is_some() { to.clone() } else { format!("{} {}", o.name, i + 1) };
                    }
                    if linked && matches!(o.kind, Kind::Mesh { .. }) {
                        let op = json!({"op": "object", "object": from, "space": "local"});
                        let n = make_node(op.as_object().unwrap().clone(), &[], None)?;
                        o.kind = Kind::Mesh { output: n.id.clone(), nodes: vec![n] };
                    }
                    o.locked = false;
                    doc.objects.insert(to.clone(), Arc::new(o));
                }
                anim::copy(doc, &names, &|from, rest, t| if from == id { shifted(t, rest, parent.matrix3.inverse() * (DVec3::from(offset) * i as f64)) } else { t.clone() });
            }
        }
        Command::TransformObjects { ids, translate, angle, axis, scale, pivot } => {
            let pass = ev.pass(doc)?;
            let axis = DVec3::from(axis).try_normalize().context("axis must not be zero")?;
            let turn = DQuat::from_axis_angle(axis, angle.to_radians());
            let scale = DVec3::from(scale);
            let below = |id: &String| ids.iter().filter(|o| *o != id).any(|o| doc.subtree(o).contains(id));
            let mut moved = vec![];
            for id in &ids {
                doc.object(id)?;
                if below(id) {
                    continue; // it already moves with its parent
                }
                let mut w = pass.world(id)?;
                let about = pivot.map_or(w.translation, DVec3::from);
                let mut arm = w.translation - about;
                if pivot.is_some() && scale != DVec3::ONE {
                    // Scale the offset along the object's own axes, like the object itself.
                    let (_, r, _) = w.to_scale_rotation_translation();
                    arm = r * ((r.inverse() * arm) * scale);
                }
                w.translation = about + turn * arm + DVec3::from(translate);
                w.matrix3 = DMat3::from_quat(turn) * w.matrix3 * DMat3::from_diagonal(scale);
                moved.push((id.clone(), base(&pass, &doc.object(id)?.parent)?.inverse() * w, w.translation));
            }
            for (id, local, goal) in moved {
                let o = doc.object_mut(&id)?;
                let old = o.transform.clone();
                set_world(o, local);
                // Parts that did not change keep their expressions.
                if angle == 0.0 {
                    o.transform.rotation = old.rotation;
                }
                if scale == DVec3::ONE {
                    o.transform.scale = old.scale;
                }
                // An attached object stays attached, with a new offset.
                if doc.object(&id)?.attach.is_some() {
                    let pass = ev.pass(doc)?;
                    let slip = goal - pass.world(&id)?.translation;
                    let params = pass.params;
                    let a = doc.object_mut(&id)?.attach.as_mut().unwrap();
                    a.offset = num3(get3(&a.offset, &params)? + slip * a.mask());
                }
            }
        }
        Command::Place { id, at, to, offset, axes } => {
            let axes = axes.unwrap_or_else(|| "xyz".into());
            if axes.is_empty() || axes.chars().any(|c| !"xyz".contains(c)) {
                bail!("axes must be some of x, y, z, e.g. \"xy\"");
            }
            loosen(doc, ev, &id)?;
            let link = Attach { at, to, offset, axes };
            if matches!(doc.object(&id)?.kind, Kind::Group) || link.to.object.is_none() {
                // A group's extent depends on its own place, and a fixed point never moves: placing once is enough.
                let pass = ev.pass(doc)?;
                let own = pass.anchor(&Anchor { object: Some(id.clone()), at: link.at.clone(), point: None })?;
                let mut w = pass.world(&id)?;
                w.translation += (pass.anchor(&link.to)? + get3(&link.offset, &pass.params)? - own) * link.mask();
                let local = base(&pass, &doc.object(&id)?.parent)?.inverse() * w;
                doc.object_mut(&id)?.transform.position = num3(local.translation);
            } else {
                doc.object_mut(&id)?.attach = Some(link);
                ev.pass(doc)?.world(&id)?;
            }
        }
        Command::Repeat { var, count, commands } => {
            let params = ev.pass(doc)?.params;
            let n = count.get(&params)?;
            if !(0.0..=2000.0).contains(&n) || n.fract() != 0.0 || !var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                bail!("repeat needs a variable name and a whole count up to 2000");
            }
            for i in 0..n as u32 {
                for c in &commands {
                    let mut c = c.clone();
                    crate::expr::substitute(&mut c, &var, i as f64, &params)?;
                    let at = || format!("{var}={i}, {}", c["cmd"].as_str().unwrap_or("?"));
                    apply(doc, ev, parse(&c).with_context(at)?).with_context(at)?;
                }
                if doc.objects.len() > 20_000 {
                    bail!("too many objects; use an array or scatter step instead");
                }
            }
        }
        Command::AddNode { object, node, after } => {
            stock_nodes(doc, std::slice::from_ref(&node));
            let (nodes, output) = mesh_parts(doc.object_mut(&object)?)?;
            let after = after.unwrap_or_else(|| output.clone());
            let at = node_index(nodes, &after)?;
            let n = make_node(node, nodes, Some(&after))?;
            // A new generator or a node that does not build on `after` is only added, not wired in.
            if n.inputs.contains(&after) {
                for other in nodes.iter_mut() {
                    other.inputs.iter_mut().filter(|i| **i == after).for_each(|i| *i = n.id.clone());
                }
                if *output == after {
                    *output = n.id.clone();
                }
            }
            nodes.insert(at + 1, n);
        }
        Command::UpdateNode { object, node, mut set } => {
            let (nodes, _) = mesh_parts(doc.object_mut(&object)?)?;
            let i = node_index(nodes, &node)?;
            if set.contains_key("id") {
                bail!("node ids cannot change because tags are named after them");
            }
            if let Some(v) = set.shift_remove("inputs") {
                nodes[i].inputs = serde_json::from_value(v).context("inputs must be a list of node ids")?;
            }
            if let Some(v) = set.shift_remove("enabled") {
                nodes[i].enabled = v.as_bool().context("enabled must be true or false")?;
            }
            merge(&mut nodes[i].op, set);
        }
        Command::RemoveNode { object, node } => {
            let (nodes, output) = mesh_parts(doc.object_mut(&object)?)?;
            let n = nodes.remove(node_index(nodes, &node)?);
            let used = *output == node || nodes.iter().any(|o| o.inputs.contains(&node));
            match n.inputs.first() {
                Some(first) => {
                    for o in nodes.iter_mut() {
                        o.inputs.iter_mut().filter(|i| **i == node).for_each(|i| *i = first.clone());
                    }
                    if *output == node {
                        *output = first.clone();
                    }
                }
                None if used => bail!("'{node}' is the start of the recipe and still in use; update it instead, or delete the object"),
                None => {}
            }
            anim::prune(doc);
        }
        Command::Bake { object } => {
            let mesh: Mesh = (*ev.pass(doc)?.object(&object)?.1).clone();
            let id = ev.put(mesh);
            let (nodes, output) = mesh_parts(doc.object_mut(&object)?)?;
            let op = json!({"op": "stored", "mesh": id});
            let n = make_node(op.as_object().unwrap().clone(), &[], None)?;
            *output = n.id.clone();
            *nodes = vec![n];
            anim::prune(doc);
        }
        Command::SetMaterial { id, mut set } => {
            check_id(&id)?;
            let fresh = look::expand(look::MATERIALS, &mut set)?;
            let old = doc.materials.get(&id).filter(|_| !fresh).cloned().unwrap_or_default();
            let mut v = serde_json::to_value(old)?;
            merge(v.as_object_mut().unwrap(), set);
            let m: Material = serde_json::from_value(v).with_context(|| format!("material '{id}'"))?;
            m.check()?;
            doc.materials.insert(id, m);
        }
        Command::DeleteMaterial { id } => {
            if doc.materials.remove(&id).is_none() {
                bail!("no material '{id}'");
            }
            let paints = |o: &Object| match &o.kind {
                Kind::Mesh { nodes, .. } => nodes.iter().any(|n| n.op.get("material").and_then(Value::as_str) == Some(&id)),
                _ => false,
            };
            if let Some((k, _)) = doc.objects.iter().find(|(_, o)| o.material.as_ref() == Some(&id) || paints(o)) {
                bail!("material '{id}' is still used by '{k}'");
            }
            anim::prune(doc);
        }
        Command::SetParam { name, value } => {
            let ok = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name != "pi" && name != "t";
            if !ok || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                bail!("parameter name '{name}' must be a word of letters, digits and _ (pi and t, the time, are taken)");
            }
            doc.params.insert(name, serde_json::to_value(value)?);
        }
        Command::DeleteParam { name } => {
            if doc.params.remove(&name).is_none() {
                bail!("no parameter '{name}'");
            }
            anim::prune(doc);
        }
        Command::SetEnvironment { mut set } => {
            let fresh = look::expand(look::ENVIRONMENTS, &mut set)?;
            let old = if fresh { Environment::default() } else { doc.environment.clone() };
            let mut v = serde_json::to_value(old)?;
            merge(v.as_object_mut().unwrap(), set);
            let e: Environment = serde_json::from_value(v).context("environment")?;
            e.check()?;
            doc.environment = e;
        }
        Command::Animate { target, keys, value, repeat } => anim::animate(doc, ev, &target, keys, value, repeat)?,
        Command::Motion { ids, motion, start, duration, amount, axis, around, stagger } => {
            for (i, id) in ids.iter().enumerate() {
                let start = start + stagger * i as f64;
                anim::motion(doc, ev, id, &anim::Move { motion, start, duration, amount, axis, around })?;
            }
        }
        Command::Pose { t, commands, ease } => anim::pose(doc, ev, t, &commands, ease)?,
        Command::SetTimeline { duration, fps, looped } => {
            let line = &mut doc.timeline;
            line.duration = duration.unwrap_or(line.duration);
            line.fps = fps.unwrap_or(line.fps);
            line.looped = looped.unwrap_or(line.looped);
            if !(0.0..=3600.0).contains(&line.duration) || !(1..=120).contains(&line.fps) {
                bail!("duration must be 0 to 3600 seconds and fps 1 to 120");
            }
        }
        Command::Rig { id, bones } => crate::rig::bind(doc, ev, &id, &bones)?,
        Command::Physics { ids, set } => {
            let set: NodeSpec = serde_json::from_value(crate::expr::resolve(&set.into(), &ev.pass(doc)?.params)?)?;
            for id in &ids {
                let mut v = serde_json::to_value(doc.object(id)?.physics.clone().unwrap_or_default())?;
                merge(v.as_object_mut().unwrap(), set.clone());
                let mut p: Physics = serde_json::from_value(v).with_context(|| format!("physics of '{id}'"))?;
                // To make something fixed ends its physics, unless it shall break from now on.
                if p.body == Body::Fixed && set.contains_key("body") && !set.contains_key("breaks") {
                    p.breaks = None;
                }
                if p.body == Body::Liquid && doc.object(id)?.material.is_none() {
                    stock(doc, Some("water"));
                    doc.object_mut(id)?.material = Some("water".into());
                }
                p.check(&ev.pass(doc)?, id)?;
                if p.acts() {
                    let end = if doc.timeline.duration > 0.0 { p.start + 1.0 } else { p.start + 5.0 };
                    anim::reach(&mut doc.timeline, end);
                }
                doc.object_mut(id)?.physics = Some(p).filter(|p| *p != Physics::default());
            }
        }
        Command::Freeze { ids, t } => freeze(doc, ev, &ids, t)?,
    }
    Ok(())
}

/// Makes geometry in world space the shape of an object, which stays in its group.
fn store(doc: &mut Document, ev: &Evaluator, id: &str, mut mesh: Mesh) -> Result<()> {
    mesh.transform(&base(&ev.pass(doc)?, &doc.object(id)?.parent)?.inverse());
    let op = json!({"op": "stored", "mesh": ev.put(mesh)});
    let n = make_node(op.as_object().unwrap().clone(), &[], None)?;
    let o = doc.object_mut(id)?;
    (o.attach, o.transform) = (None, Transform::default());
    o.kind = Kind::Mesh { output: n.id.clone(), nodes: vec![n] };
    Ok(())
}

fn freeze(doc: &mut Document, ev: &Evaluator, ids: &[String], t: f64) -> Result<()> {
    if !(0.0..=3600.0).contains(&t) {
        bail!("t must be between 0 and 3600 seconds");
    }
    let then = anim::at(doc, ev, t)?;
    let now = ev.pass(&then)?;
    for id in ids {
        let body = doc.object(id)?.physics.as_ref().filter(|p| p.acts()).with_context(|| format!("physics does not move '{id}'"))?.body;
        // Tracks of its place would pull it back at once.
        doc.timeline.tracks.retain(|k, _| anim::owner(k) != Some(id) || k.contains('/'));
        // What is broken stays where its shards lie, each object with its own.
        let broken: Vec<String> = doc.subtree(id).into_iter().filter(|k| then.moment.as_ref().is_some_and(|m| m.shards(k).is_some())).collect();
        if !broken.is_empty() {
            for k in &broken {
                let shape = Mesh { pos: now.posed(k)?, faces: now.object(k)?.1.faces.clone(), clean: false };
                store(doc, ev, k, shape)?;
            }
            doc.object_mut(id)?.physics = None;
            continue;
        }
        // Parts inside a solid that were attached to each other were stuck to it.
        let stuck = |k: &String| k != id && body == Body::Solid && doc.objects[k].attach.is_some();
        for k in doc.subtree(id).into_iter().filter(stuck).collect::<Vec<_>>() {
            let local = base(&now, &doc.object(&k)?.parent)?.inverse() * now.world(&k)?;
            let o = doc.object_mut(&k)?;
            o.attach = None;
            set_world(o, local);
        }
        let (world, parent) = (now.world(id)?, base(&ev.pass(doc)?, &doc.object(id)?.parent)?);
        let o = doc.object_mut(id)?;
        (o.attach, o.physics) = (None, None);
        if !matches!(body, Body::Cloth | Body::Liquid) {
            set_world(o, parent.inverse() * world);
            continue;
        }
        let mut mesh: Mesh = (*now.object(id)?.1).clone();
        mesh.transform(&world);
        store(doc, ev, id, mesh)?;
    }
    anim::prune(doc);
    Ok(())
}

/// A copy that stands elsewhere also moves elsewhere.
fn shifted(t: &anim::Track, rest: &str, by: DVec3) -> anim::Track {
    let mut t = t.clone();
    let add = |v: &mut Value, d: f64| {
        *v = match &*v {
            Value::String(s) => json!(format!("=({})+{d}", s.trim_start_matches('='))),
            v => json!(v.as_f64().unwrap_or(0.0) + d),
        }
    };
    let whole = rest == ".position" || rest == ".offset";
    let axis = [".x", ".y", ".z"].iter().position(|a| rest == format!(".position{a}") || rest == format!(".offset{a}"));
    for v in t.keys.iter_mut().map(|k| &mut k.1).chain(&mut t.value) {
        match (v, axis) {
            (Value::Array(a), None) if whole => a.iter_mut().zip(by.to_array()).filter(|(_, d)| *d != 0.0).for_each(|(v, d)| add(v, d)),
            (v, Some(i)) if by[i] != 0.0 => add(v, by[i]),
            _ => {}
        }
    }
    t
}

/// Objects whose geometry this object's recipe uses.
pub fn references(o: &Object) -> Vec<String> {
    match &o.kind {
        Kind::Mesh { nodes, .. } => nodes
            .iter()
            .filter(|n| n.op_name() == "object")
            .filter_map(|n| n.op.get("object")?.as_str().map(String::from))
            .collect(),
        _ => vec![],
    }
}
