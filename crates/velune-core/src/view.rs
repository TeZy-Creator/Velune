//! What the renderer gets: one moment as JSON, or a whole animation baked for playback.
use crate::anim;
use crate::doc::{Document, Kind, LightKind, Object, look_rotation};
use crate::effect::Effect;
use crate::eval::{Evaluator, Pass};
use crate::inspect;
use crate::mesh::Mesh;
use crate::rig::Skin;
use anyhow::{Result, bail};
use glam::{DAffine3, DMat4};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A mesh as the renderer wants it, with its weights if it has bones.
#[derive(Clone)]
pub struct Shape {
    pub mesh: Arc<Mesh>,
    pub skin: Option<Skin>,
    /// A liquid: round everywhere, and without lines, which nobody needs and which would double its size.
    pub wet: bool,
    /// Cloth that liquids touched: `skin` is how wet it is.
    pub damp: bool,
}

impl Shape {
    pub fn bytes(&self) -> Vec<u8> {
        inspect::render_bytes(&self.mesh, self.skin.as_ref().map(|s| &s[..]), self.wet, self.damp)
    }
}

pub type Shapes = HashMap<String, Shape>;

fn cols(m: DAffine3) -> [f32; 16] {
    DMat4::from(m).as_mat4().to_cols_array()
}

/// Key, geometry and whether it is an open sheet.
fn shape(pass: &Pass, id: &str) -> Result<(String, Shape, bool)> {
    let (key, mesh) = pass.object(id)?;
    let open = !pass.closed(&(key, mesh.clone()));
    let (key, skin) = pass.skin(id, key, &mesh)?.map_or((key, None), |(k, s)| (k, Some(s)));
    let moment = pass.doc.moment.as_ref();
    let damp = moment.and_then(|m| m.damp(id)).transpose()?;
    let (wet, damp, skin) = (moment.is_some_and(|m| m.liquid(id)), damp.is_some(), damp.or(skin));
    Ok((format!("{key:016x}"), Shape { mesh, skin, wet, damp }, open))
}

fn look(o: &Object, s: &Shape) -> Vec<Option<String>> {
    let mut slots = inspect::slots(&s.mesh);
    slots[0] = o.material.clone();
    slots
}

/// The built-in sun gives way to one that somebody placed.
fn sun(doc: &Document) -> Result<Option<Value>> {
    let e = &doc.environment;
    let own = doc.objects.iter().any(|(id, o)| matches!(&o.kind, Kind::Light(l) if l.light == LightKind::Sun) && doc.shown(id));
    if e.sun_intensity <= 0.0 || own {
        return Ok(None);
    }
    let m = DMat4::from_quat(look_rotation(-e.sun_direction())?).as_mat4();
    Ok(Some(json!({"kind": LightKind::Sun, "matrix": m.to_cols_array(), "color": e.sun_color, "intensity": e.sun_intensity, "softness": e.sun_softness})))
}

fn environment(doc: &Document) -> Result<Value> {
    let mut v = serde_json::to_value(&doc.environment)?;
    if doc.environment.background == "sky" {
        v["background"] = Value::Null;
    }
    Ok(v)
}

fn effect(id: &str, e: &Effect, matrix: [f32; 16]) -> Result<Value> {
    let mut v = serde_json::to_value(e)?;
    (v["id"], v["matrix"], v["size"]) = (json!(id), json!(matrix), json!(e.size()));
    Ok(v)
}

/// Seconds between the places an effect remembers, and how many: smoke hangs where its source has been. The renderer knows both, too.
const TRAIL: (f64, usize) = (0.125, 40);

/// Tells the effects in the picture of a moment `t` where they came from. `doc` is the document with its tracks.
pub fn trails(ev: &Evaluator, doc: &Document, t: f64, scene: &mut Value) -> Result<()> {
    let effects = scene["effects"].as_array_mut().into_iter().flatten();
    let trails = |id: &str| matches!(&doc.objects[id].kind, Kind::Effect(e) if !e.is_weather());
    let moving = if doc.timeline.duration > 0.0 { anim::moving(doc, &Default::default()) } else { Default::default() };
    let mut effects: Vec<(String, &mut Value)> = effects.map(|e| (e["id"].as_str().unwrap_or("").to_string(), e)).filter(|(id, _)| moving.contains(id) && trails(id)).collect();
    if effects.is_empty() {
        return Ok(());
    }
    let mut player = anim::Player::new(doc, ev)?;
    let mut places = vec![vec![]; effects.len()];
    for k in 0..TRAIL.1 {
        player.go(ev, (t - k as f64 * TRAIL.0).max(0.0))?;
        let pass = ev.pass(&player.doc)?;
        for ((id, _), p) in effects.iter().zip(&mut places) {
            p.push(cols(pass.world(id)?));
        }
    }
    effects.iter_mut().zip(places).for_each(|((_, e), p)| e["trail"] = json!(p));
    Ok(())
}

/// One moment. `ghost` marks objects by id, mesh key and place.
pub fn scene(pass: &Pass, ghost: &dyn Fn(&str, &str, DAffine3) -> bool) -> Result<(Value, Shapes)> {
    let doc = pass.doc;
    let (mut objects, mut lights, mut cameras, mut effects, mut joints) = (vec![], vec![], vec![], vec![], vec![]);
    let (mut errors, mut shapes) = (Map::new(), Shapes::new());
    lights.extend(sun(doc)?);
    for (id, o) in &doc.objects {
        let Ok(m) = pass.world(id) else { continue };
        if !doc.shown(id) {
            continue;
        }
        let matrix = cols(m);
        match &o.kind {
            Kind::Mesh { .. } => match shape(pass, id).and_then(|s| Ok((s, pass.bones(id)?))) {
                Ok(((key, s, open), bones)) => {
                    let mut v = json!({"id": id, "mesh": key, "matrix": matrix, "materials": look(o, &s), "two_sided": open, "ghost": ghost(id, &key, m)});
                    if !bones.is_empty() {
                        v["bones"] = json!(bones.into_iter().map(cols).collect::<Vec<_>>());
                        for b in &o.rig {
                            let up = doc.objects[&b.id].parent.as_ref().filter(|p| o.rig.iter().any(|b| b.id == **p));
                            joints.push(json!({"id": b.id, "parent": up, "matrix": cols(pass.world(&b.id)?)}));
                        }
                    }
                    objects.push(v);
                    shapes.insert(key, s);
                }
                Err(e) => {
                    errors.insert(id.clone(), json!(format!("{e:#}")));
                }
            },
            Kind::Light(l) => lights.push(json!({"id": id, "kind": l.light, "matrix": matrix, "color": l.color, "intensity": l.intensity,
                                                 "angle": l.angle, "softness": l.softness})),
            Kind::Camera(c) => cameras.push(json!({"id": id, "matrix": matrix, "camera": c})),
            Kind::Effect(e) => effects.push(effect(id, e, matrix)?),
            Kind::Group => {}
        }
    }
    let v = json!({"objects": objects, "effects": effects, "lights": lights, "cameras": cameras, "joints": joints, "materials": doc.materials,
                   "environment": environment(doc)?, "errors": errors});
    Ok((v, shapes))
}

// ---- playback ---------------------------------------------------------------------------------

/// What can change about one object, at one frame.
struct Part {
    matrix: [f32; 16],
    shown: bool,
    shape: Option<String>,
    bones: Vec<[f32; 16]>,
    props: Value,
}

struct Frame {
    parts: Vec<Part>,
    sun: Option<Value>,
    environment: Value,
    materials: Map<String, Value>,
}

/// More different vertices than this would not fit an ordinary graphics card next to everything else.
const MAX_VERTS: usize = 6_000_000;

/// Samples the whole timeline on all cores. The renderer then plays it without asking anything again.
/// Layout: u32 length of the JSON, the JSON padded to 4 bytes, then matrices (16 f32), channel after channel.
pub fn bake(ev: &Evaluator, doc: &Document) -> Result<(Vec<u8>, Shapes)> {
    let line = &doc.timeline;
    if line.duration <= 0.0 {
        bail!("nothing is animated yet");
    }
    let count = line.frames();
    if count > 20_000 {
        bail!("{count} frames are too many to play; shorten the timeline or lower fps");
    }
    let moving = anim::moving_shapes(doc);
    let active = anim::moving(doc, &moving);
    let all: Vec<&String> = doc.objects.keys().collect();
    let still: HashMap<String, (u64, Arc<Mesh>)> = {
        let pass = ev.pass(doc)?;
        let fixed = doc.objects.iter().filter(|(id, o)| matches!(o.kind, Kind::Mesh { .. }) && !moving.contains(*id));
        fixed.filter_map(|(id, _)| Some((id.clone(), pass.object(id).ok()?))).collect()
    };
    let lit: Vec<&str> = line.tracks.keys().filter_map(|k| k.strip_prefix("material:")?.split_once('.')).map(|(m, _)| m).collect();

    // The first frame looks at everything, the others only at what can move.
    let sample = |player: &mut anim::Player, f: usize, ids: &[&String]| -> Result<(Frame, Shapes, Vec<(String, Value)>)> {
        player.go(ev, f as f64 / line.fps as f64)?;
        let now = &player.doc;
        let pass = ev.pass(now)?;
        pass.know(&still);
        let (mut parts, mut shapes, mut slots) = (vec![], Shapes::new(), vec![]);
        for id in ids {
            let o = &now.objects[*id];
            let mut part = Part { matrix: cols(pass.world(id)?), shown: now.shown(id), shape: None, bones: vec![], props: Value::Null };
            match &o.kind {
                // A recipe that fails for a moment is not drawn at that moment.
                Kind::Mesh { .. } => match shape(&pass, id) {
                    Ok((key, s, open)) => {
                        part.bones = pass.bones(id)?.into_iter().map(cols).collect();
                        slots.push((format!("{id} {key}"), json!({"key": key, "materials": look(o, &s), "two_sided": open})));
                        shapes.insert(key.clone(), s);
                        part.shape = Some(key);
                    }
                    Err(_) => part.shown = false,
                },
                Kind::Light(l) => {
                    let on = if part.shown { l.intensity } else { 0.0 };
                    part.props = json!({"color": l.color, "intensity": on, "angle": l.angle, "softness": l.softness});
                }
                Kind::Camera(c) => part.props = serde_json::to_value(c)?,
                Kind::Effect(e) => part.props = effect(id, e, part.matrix)?,
                Kind::Group => {}
            }
            parts.push(part);
        }
        let materials = lit.iter().map(|m| Ok((m.to_string(), serde_json::to_value(&now.materials[*m])?))).collect::<Result<_>>()?;
        Ok((Frame { parts, sun: sun(now)?, environment: environment(now)?, materials }, shapes, slots))
    };

    let mut start = anim::Player::new(doc, ev)?;
    let (whole, first_shapes, first_slots) = sample(&mut start, 0, &all)?;
    let ids: Vec<&String> = all.iter().copied().filter(|id| active.contains(*id)).collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8).min(count);
    let work = || {
        let (mut frames, mut shapes, mut slots) = (vec![], Shapes::new(), HashMap::new());
        let mut player = anim::Player::new(doc, ev)?;
        loop {
            let f = next.fetch_add(1, Ordering::Relaxed);
            if f >= count {
                return Ok((frames, shapes, slots));
            }
            let (frame, s, l) = sample(&mut player, f, &ids)?;
            frames.push((f, frame));
            shapes.extend(s);
            slots.extend(l);
            if shapes.values().map(|s| s.mesh.pos.len()).sum::<usize>() > MAX_VERTS {
                bail!("the geometry changes in too many frames to keep; animate places, bones or fewer steps, or lower fps");
            }
        }
    };
    let results: Vec<Result<_>> = std::thread::scope(|s| {
        let all: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        all.into_iter().map(|t| t.join().unwrap_or_else(|_| Err(anyhow::anyhow!("baking failed")))).collect()
    });
    let (mut frames, mut shapes, mut slots) = (vec![], first_shapes, first_slots.into_iter().collect::<HashMap<_, _>>());
    for r in results {
        let (f, s, l) = r?;
        frames.extend(f);
        shapes.extend(s);
        slots.extend(l);
    }
    if shapes.values().map(|s| s.mesh.pos.len()).sum::<usize>() > MAX_VERTS {
        bail!("the geometry changes in too many frames to keep; animate places, bones or fewer steps, or lower fps");
    }
    frames.sort_by_key(|f| f.0);
    let frames: Vec<Frame> = frames.into_iter().map(|f| f.1).collect();

    let mut channels: Vec<f32> = vec![];
    let mut channel = |get: &dyn Fn(&Frame) -> [f32; 16]| -> Value {
        let first = get(&frames[0]);
        if frames.iter().all(|f| get(f) == first) {
            return Value::Null;
        }
        frames.iter().for_each(|f| channels.extend(get(f)));
        json!(channels.len() / 16 / count - 1)
    };
    /// All values if they change.
    fn series<T: PartialEq + serde::Serialize>(all: Vec<T>) -> Value {
        if all.iter().all(|x| *x == all[0]) { Value::Null } else { json!(all) }
    }
    let (mut objects, mut lights, mut cameras, mut effects) = (vec![], vec![], vec![], vec![]);
    let first = &frames[0];
    let suns = series(frames.iter().map(|f| f.sun.clone()).collect());
    let mut moved_lights = vec![];
    // The built-in sun always has the first place, dark if there is none.
    let dark = json!({"kind": "sun", "intensity": 0.0});
    lights.push(first.sun.clone().unwrap_or(dark.clone()));
    let suns: Value = suns.as_array().map_or(Value::Null, |a| a.iter().map(|s| if s.is_null() { dark.clone() } else { s.clone() }).collect());
    // Things that stay as they are have the same shape in the clip, only without series.
    let place: HashMap<&String, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    for (id, part) in all.iter().zip(&whole.parts) {
        let o = &doc.objects[*id];
        let Some(&i) = place.get(*id) else {
            match &o.kind {
                Kind::Mesh { .. } if part.shown => {
                    let looks: Vec<&Value> = part.shape.iter().filter_map(|k| slots.get(&format!("{id} {k}"))).collect();
                    objects.push(json!({"id": id, "matrix": part.matrix, "bones": part.bones, "path": null, "bone_paths": vec![Value::Null; part.bones.len()],
                                        "shown": null, "visible": true, "shapes": looks, "picks": null}));
                }
                Kind::Light(l) => {
                    let mut v = json!({"id": id, "kind": l.light, "matrix": part.matrix});
                    v.as_object_mut().unwrap().extend(part.props.as_object().unwrap().clone());
                    lights.push(v);
                }
                Kind::Camera(_) => cameras.push(json!({"id": id, "matrix": part.matrix, "camera": part.props, "path": null, "props": null})),
                Kind::Effect(_) if part.shown => effects.push(json!({"look": part.props, "path": null, "looks": null, "shown": null})),
                _ => {}
            }
            continue;
        };
        let props = || series(frames.iter().map(|f| f.parts[i].props.clone()).collect());
        match &o.kind {
            Kind::Mesh { .. } if frames.iter().any(|f| f.parts[i].shown) => {
                let mut keys: Vec<&String> = vec![];
                let picks: Vec<usize> = frames.iter().map(|f| {
                    let Some(k) = &f.parts[i].shape else { return 0 };
                    keys.iter().position(|x| *x == k).unwrap_or_else(|| {
                        keys.push(k);
                        keys.len() - 1
                    })
                }).collect();
                let shown: Vec<u8> = frames.iter().map(|f| f.parts[i].shown as u8).collect();
                // Shards only show up once something breaks.
                let mut rest = part.bones.clone();
                rest.resize(frames.iter().map(|f| f.parts[i].bones.len()).max().unwrap_or(0).max(rest.len()), part.matrix);
                let bones: Vec<Value> = (0..rest.len()).map(|b| channel(&|f| f.parts[i].bones.get(b).copied().unwrap_or(rest[b]))).collect();
                let looks: Vec<&Value> = keys.iter().filter_map(|k| slots.get(&format!("{id} {k}"))).collect();
                objects.push(json!({"id": id, "matrix": part.matrix, "bones": rest, "path": channel(&|f| f.parts[i].matrix), "bone_paths": bones,
                                    "shown": series(shown), "visible": part.shown, "shapes": looks, "picks": series(picks)}));
            }
            Kind::Light(l) => {
                let mut v = json!({"id": id, "kind": l.light, "matrix": part.matrix});
                v.as_object_mut().unwrap().extend(part.props.as_object().unwrap().clone());
                moved_lights.push(json!({"light": lights.len(), "path": channel(&|f| f.parts[i].matrix), "props": props()}));
                lights.push(v);
            }
            Kind::Camera(_) => cameras.push(json!({"id": id, "matrix": part.matrix, "camera": part.props, "path": channel(&|f| f.parts[i].matrix), "props": props()})),
            Kind::Effect(_) if frames.iter().any(|f| f.parts[i].shown) => {
                // The place has a channel of its own.
                let still = |f: &Frame| {
                    let mut v = f.parts[i].props.clone();
                    v["matrix"] = json!(part.matrix);
                    v
                };
                let shown = series(frames.iter().map(|f| f.parts[i].shown as u8).collect());
                effects.push(json!({"look": part.props, "path": channel(&|f| f.parts[i].matrix), "looks": series(frames.iter().map(still).collect()), "shown": shown}));
            }
            _ => {}
        }
    }
    let materials: BTreeMap<&str, Value> = lit.iter().map(|m| (*m, frames.iter().map(|f| f.materials[*m].clone()).collect())).collect();
    let head = json!({"fps": line.fps, "frames": count, "duration": line.duration, "loop": line.looped, "objects": objects, "lights": lights, "suns": suns,
        "moved_lights": moved_lights, "cameras": cameras, "effects": effects, "materials": doc.materials, "material_series": materials,
        "environment": first.environment, "environment_series": series(frames.iter().map(|f| f.environment.clone()).collect()),
        "meshes": shapes.keys().collect::<Vec<_>>()});
    let mut text = serde_json::to_vec(&head)?;
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    out.extend(text);
    channels.iter().for_each(|x| out.extend(x.to_le_bytes()));
    Ok((out, shapes))
}
