//! Motion. Tracks change any property over time; a moment of the animation is an ordinary document,
//! so everything that works on a document (view, render, measure, export) works at any time.
use crate::command;
use crate::doc::{Document, Kind, Num, Num3, Object};
use crate::eval::Evaluator;
use crate::expr::{self, Params};
use anyhow::{Context, Result, anyhow, bail};
use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timeline {
    /// Seconds; 0 while nothing is animated.
    pub duration: f64,
    pub fps: u32,
    #[serde(rename = "loop")]
    pub looped: bool,
    pub tracks: BTreeMap<String, Arc<Track>>,
}

impl Default for Timeline {
    fn default() -> Self {
        Self { duration: 0.0, fps: 30, looped: true, tracks: BTreeMap::new() }
    }
}

impl Timeline {
    /// Samples from 0 to the end, both included.
    pub fn frames(&self) -> usize {
        (self.duration * self.fps as f64).round() as usize + 1
    }
}

/// Either keys or a formula over `t`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Key>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// The keys start again after the last one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub repeat: bool,
}

/// Time, value, and how the value gets here from the key before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key(pub f64, pub Value, #[serde(default)] pub Ease);

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Ease {
    /// Starts and stops gently and flows through keys in between, without overshoot.
    #[default]
    Smooth,
    Linear,
    /// Starts slowly.
    In,
    /// Ends slowly.
    Out,
    /// Overshoots a little.
    Back,
    Bounce,
    Elastic,
    /// Jumps when the key is reached.
    Hold,
}

fn ease(e: Ease, k: f64) -> f64 {
    let r = 1.0 - k;
    match e {
        Ease::Smooth => k * k * (3.0 - 2.0 * k),
        Ease::Linear => k,
        Ease::In => k * k * k,
        Ease::Out => 1.0 - r * r * r,
        Ease::Back => 1.0 - r * r * (2.70158 * r - 1.70158),
        Ease::Bounce => {
            let part = |k: f64, up: f64| 7.5625 * k * k + up;
            match k * 2.75 {
                x if x < 1.0 => part(k, 0.0),
                x if x < 2.0 => part(k - 1.5 / 2.75, 0.75),
                x if x < 2.5 => part(k - 2.25 / 2.75, 0.9375),
                _ => part(k - 2.625 / 2.75, 0.984375),
            }
        }
        Ease::Elastic if k > 0.0 && k < 1.0 => 1.0 + 2f64.powf(-10.0 * k) * ((k * 10.0 - 0.75) * std::f64::consts::TAU / 3.0).sin(),
        Ease::Elastic => k,
        Ease::Hold => k.floor(),
    }
}

// ---- values -----------------------------------------------------------------------------------

fn colour(s: &str) -> Option<[f64; 3]> {
    crate::doc::hex(s).ok()
}

/// All numbers inside a value, colours as three; false if something in it cannot be blended.
fn numbers(v: &Value, out: &mut Vec<f64>) -> bool {
    match v {
        Value::Number(n) => out.push(n.as_f64().unwrap_or(0.0)),
        Value::Array(a) => return a.iter().all(|v| numbers(v, out)),
        Value::String(s) => match colour(s) {
            Some(c) => out.extend(c),
            None => return false,
        },
        _ => return false,
    }
    true
}

/// `like` with other numbers in it.
fn rebuild(like: &Value, from: &mut impl Iterator<Item = f64>) -> Value {
    match like {
        Value::Array(a) => a.iter().map(|v| rebuild(v, from)).collect(),
        Value::String(_) => {
            let c: Vec<u8> = from.take(3).map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
            json!(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
        }
        _ => json!(from.next().unwrap_or(0.0)),
    }
}

/// Computes "=expressions" and "{…}" in text, with `t` as the time.
fn compute(v: &Value, t: f64, params: &Params) -> Result<Value> {
    let mut v = v.clone();
    expr::substitute(&mut v, "t", t, params)?;
    expr::resolve(&v, params)
}

impl Track {
    pub fn at(&self, mut t: f64, params: &Params) -> Result<Value> {
        let time = t;
        if let Some(v) = &self.value {
            return compute(v, time, params);
        }
        let k = &self.keys;
        let (first, last) = (k.first().context("a track needs keys")?, k.last().unwrap());
        let span = last.0 - first.0;
        let wraps = self.repeat && span > 0.0;
        if wraps && t > first.0 {
            t = first.0 + (t - first.0).rem_euclid(span);
        }
        let i = k.partition_point(|k| k.0 <= t);
        if i == 0 {
            return compute(&first.1, time, params);
        }
        if i == k.len() {
            return compute(&last.1, time, params);
        }
        let (a, b) = (&k[i - 1], &k[i]);
        let (va, vb) = (compute(&a.1, time, params)?, compute(&b.1, time, params)?);
        let (mut na, mut nb) = (vec![], vec![]);
        let x = (t - a.0) / (b.0 - a.0);
        if !(numbers(&va, &mut na) && numbers(&vb, &mut nb) && na.len() == nb.len()) {
            return Ok(va);
        }
        if b.2 != Ease::Smooth {
            let e = ease(b.2, x);
            return Ok(rebuild(&vb, &mut na.iter().zip(&nb).map(|(a, b)| a + (b - a) * e)));
        }
        // Hermite with monotone slopes: flows through the keys but never overshoots them.
        let near = |i: usize, shift: f64| -> Result<Option<(f64, Vec<f64>)>> {
            let mut n = vec![];
            let ok = numbers(&compute(&k[i].1, time, params)?, &mut n) && n.len() == na.len();
            Ok(ok.then_some((k[i].0 + shift, n)))
        };
        let before = if i >= 2 { near(i - 2, 0.0)? } else if wraps && k.len() > 2 { near(k.len() - 2, -span)? } else { None };
        let after = if i + 1 < k.len() { near(i + 1, 0.0)? } else if wraps && k.len() > 2 { near(1, span)? } else { None };
        let h = b.0 - a.0;
        let slope = |d: f64, other: Option<f64>| match other {
            Some(o) if o * d > 0.0 => 2.0 * o * d / (o + d),
            _ => 0.0,
        };
        let blend = |j: usize| {
            let d = (nb[j] - na[j]) / h;
            let m0 = slope(d, before.as_ref().map(|(s, v)| (na[j] - v[j]) / (a.0 - s))) * h;
            let m1 = slope(d, after.as_ref().map(|(s, v)| (v[j] - nb[j]) / (s - b.0))) * h;
            let (x2, x3) = (x * x, x * x * x);
            na[j] * (2.0 * x3 - 3.0 * x2 + 1.0) + m0 * (x3 - 2.0 * x2 + x) + nb[j] * (3.0 * x2 - 2.0 * x3) + m1 * (x3 - x2)
        };
        Ok(rebuild(&vb, &mut (0..na.len()).map(blend)))
    }

    /// Adds a key or replaces the one at (nearly) the same time. A repeating track keeps its length.
    fn put(&mut self, mut t: f64, v: Value, ease: Option<Ease>) {
        if let (true, Some((a, b))) = (self.repeat, self.keys.first().map(|k| k.0).zip(self.keys.last().map(|k| k.0)))
            && b > a
        {
            t = a + (t - a).rem_euclid(b - a);
            // The end of the loop is its beginning.
            if t - a < 1e-3 || b - t < 1e-3 {
                for k in [0, self.keys.len() - 1] {
                    self.keys[k].1 = v.clone();
                }
                return;
            }
        }
        match self.keys.iter_mut().find(|k| (k.0 - t).abs() < 1e-3) {
            Some(k) => *k = Key(k.0, v, ease.unwrap_or(k.2)),
            None => {
                let i = self.keys.partition_point(|k| k.0 < t);
                self.keys.insert(i, Key(t, v, ease.unwrap_or_default()));
            }
        }
    }
}

// ---- targets ----------------------------------------------------------------------------------

#[derive(Debug)]
enum Place<'a> {
    Object(&'a str, &'a str),
    Node(&'a str, &'a str, &'a str),
    Material(&'a str, &'a str),
    Environment(&'a str),
    Param(&'a str),
}

const HELP: &str = "a target looks like lamp.position, lamp.position.z, lamp.intensity, sign/text1.text (object/step.parameter), \
                    material:glow.emissive_strength, environment:sun_elevation or param:open";

fn place(target: &str) -> Result<(Place<'_>, Option<usize>)> {
    let bad = || anyhow!("'{target}' cannot be animated; {HELP}");
    let (name, axis) = match target.rsplit_once('.') {
        Some((head, part)) if head.contains('.') || head.starts_with("environment:") => {
            let axis = ["x", "y", "z"].iter().position(|a| *a == part).or(part.parse().ok()).ok_or_else(bad)?;
            (head, Some(axis))
        }
        _ => (target, None),
    };
    let p = match name.split_once(':') {
        Some(("param", p)) => Place::Param(p),
        Some(("environment", k)) => Place::Environment(k),
        Some(("material", rest)) => rest.split_once('.').map(|(m, k)| Place::Material(m, k)).ok_or_else(bad)?,
        Some(_) => return Err(bad()),
        None => {
            let (o, k) = name.split_once('.').ok_or_else(bad)?;
            match o.split_once('/') {
                Some((o, n)) => Place::Node(o, n, k),
                None => Place::Object(o, k),
            }
        }
    };
    Ok((p, axis))
}

/// The object a track belongs to.
pub fn owner(target: &str) -> Option<&str> {
    match place(target).ok()?.0 {
        Place::Object(o, _) | Place::Node(o, ..) => Some(o),
        _ => None,
    }
}

fn vector(old: &mut Num3, v: Value, axis: Option<usize>) -> Result<()> {
    match axis {
        Some(i) => *old.get_mut(i).context("only x, y and z")? = serde_json::from_value(v)?,
        None => *old = serde_json::from_value(v).context("needs three numbers [x, y, z]")?,
    }
    Ok(())
}

/// Changes one field of plain data, checking its type.
fn field<T: Serialize + serde::de::DeserializeOwned>(old: &mut T, key: &str, v: Value) -> Result<()> {
    let mut all = serde_json::to_value(&*old)?;
    all[key] = v;
    *old = serde_json::from_value(all)?;
    Ok(())
}

/// Writes a value where a target points. `look_at` is left to `at`, because it needs the finished places.
fn set(doc: &mut Document, target: &str, v: Value) -> Result<()> {
    let (place, axis) = place(target)?;
    match place {
        Place::Param(p) => {
            if !doc.params.contains_key(p) {
                bail!("no parameter '{p}'");
            }
            doc.params.insert(p.into(), v);
        }
        Place::Environment(k) => {
            field(&mut doc.environment, k, v)?;
            doc.environment.check()?;
        }
        Place::Material(m, k) => {
            let m = doc.materials.get_mut(m).with_context(|| format!("no material '{m}'"))?;
            field(m, k, v)?;
            m.check()?;
        }
        Place::Node(o, n, k) => {
            let Kind::Mesh { nodes, .. } = &mut doc.object_mut(o)?.kind else { bail!("'{o}' has no recipe") };
            let n = nodes.iter_mut().find(|x| x.id == n).with_context(|| format!("no step '{n}' in '{o}'"))?;
            match axis {
                Some(i) => *n.op.get_mut(k).and_then(|a| a.get_mut(i)).with_context(|| format!("{k} has no entry {i}"))? = v,
                None => {
                    n.op.insert(k.into(), v);
                }
            }
        }
        Place::Object(o, k) => {
            let o = doc.object_mut(o)?;
            match (k, &mut o.kind) {
                ("position", _) if o.attach.is_some() => bail!("this object is attached by place; animate its offset instead"),
                ("position", _) => vector(&mut o.transform.position, v, axis)?,
                ("rotation", _) => vector(&mut o.transform.rotation, v, axis)?,
                ("scale", _) => {
                    vector(&mut o.transform.scale, v, axis)?;
                    // Things may grow from nothing, but a matrix must stay invertible.
                    for s in &mut o.transform.scale {
                        if let Num::Value(x) = s
                            && x.abs() < 1e-4
                        {
                            *x = 1e-4;
                        }
                    }
                }
                ("offset", _) => vector(&mut o.attach.as_mut().context("only attached objects have an offset")?.offset, v, axis)?,
                ("visible", _) => o.visible = v.as_bool().or(v.as_f64().map(|x| x >= 0.5)).context("visible is true or false")?,
                ("look_at", _) => {}
                ("intensity" | "color" | "angle" | "softness", Kind::Light(l)) => {
                    field(l, k, v)?;
                    crate::doc::hex(&l.color)?;
                }
                ("fov" | "aperture" | "focus", Kind::Camera(c)) => field(c, k, v)?,
                ("amount" | "color" | "size", Kind::Effect(e)) => {
                    match axis {
                        Some(i) => {
                            let mut size = e.size();
                            *size.get_mut(i).context("only x, y and z")? = serde_json::from_value(v)?;
                            e.size = Some(size);
                        }
                        None => field(e, k, v)?,
                    }
                    e.check()?;
                }
                _ => bail!(
                    "'{}' has no '{k}' to animate (every object: position rotation scale visible look_at, attached ones offset; lights: \
                     intensity color angle softness; cameras: fov aperture focus; effects: amount color size)",
                    o.name
                ),
            }
        }
    }
    Ok(())
}

/// The document at a moment, without tracks.
pub fn at(doc: &Document, ev: &Evaluator, t: f64) -> Result<Document> {
    let mut p = Player::new(doc, ev)?;
    p.go(ev, t)?;
    Ok(p.doc)
}

/// Goes from moment to moment on one copy of the document: every track writes its value every time.
pub struct Player {
    pub doc: Document,
    tracks: BTreeMap<String, Arc<Track>>,
    /// Whether the project has a parameter of its own called t.
    own: bool,
    sim: Option<Arc<crate::sim::Sim>>,
}

impl Player {
    pub fn new(doc: &Document, ev: &Evaluator) -> Result<Player> {
        let sim = if crate::sim::any(doc) { Some(crate::sim::of(ev, doc)?) } else { None };
        Ok(Player { sim, ..Player::bare(doc) })
    }

    /// Only what tracks do, without physics.
    pub fn bare(doc: &Document) -> Player {
        let line = Timeline { tracks: BTreeMap::new(), ..doc.timeline.clone() };
        let copy = Document {
            params: doc.params.clone(), materials: doc.materials.clone(), environment: doc.environment.clone(), objects: doc.objects.clone(), timeline: line, moment: None,
        };
        Player { doc: copy, tracks: doc.timeline.tracks.clone(), own: doc.params.contains_key("t"), sim: None }
    }

    pub fn go(&mut self, ev: &Evaluator, t: f64) -> Result<()> {
        let Player { doc: out, tracks, own, sim } = self;
        out.moment = sim.as_ref().map(|s| crate::sim::Moment { sim: s.clone(), t });
        if !*own {
            out.params.insert("t".into(), json!(t));
        }
        let what = |k: &str| format!("animation of {k} at {t:.2} s");
        let mut params = expr::eval_params(&out.params)?;
        let mut any = false;
        for (k, track) in tracks.iter().filter(|(k, _)| k.starts_with("param:")) {
            track.at(t, &params).and_then(|v| set(out, k, v)).with_context(|| what(k))?;
            any = true;
        }
        if any {
            params = expr::eval_params(&out.params)?;
        }
        let mut aims = vec![];
        for (k, track) in tracks.iter().filter(|(k, _)| !k.starts_with("param:")) {
            let v = track.at(t, &params).with_context(|| what(k))?;
            match k.strip_suffix(".look_at") {
                Some(id) => aims.push((id, v)),
                None => set(out, k, v).with_context(|| what(k))?,
            }
        }
        for (id, v) in aims {
            let goal = match &v {
                Value::String(o) => {
                    let anchor = crate::doc::Anchor { object: Some(o.clone()), at: "center".into(), point: None };
                    ev.pass(out)?.anchor(&anchor)?.to_array()
                }
                v => serde_json::from_value(v.clone()).context("look_at needs a point [x, y, z] or the id of an object")?,
            };
            command::aim(out, ev, id, goal).with_context(|| what(id))?;
        }
        Ok(())
    }
}

/// Tries new tracks at their keys, so that mistakes are refused now and not while playing.
pub fn check<'a>(doc: &Document, ev: &Evaluator, changed: impl Iterator<Item = &'a String>) -> Result<()> {
    let mut times = vec![0, (doc.timeline.duration * 500.0) as i64, (doc.timeline.duration * 1000.0) as i64];
    times.extend(changed.filter_map(|k| doc.timeline.tracks.get(k)).flat_map(|t| &t.keys).map(|k| (k.0 * 1000.0) as i64));
    times.sort_unstable();
    times.dedup();
    let step = times.len().div_ceil(12);
    let mut player = Player::bare(doc);
    let moving = moving_shapes(doc);
    for t in times.into_iter().step_by(step) {
        let t = t as f64 / 1000.0;
        player.go(ev, t)?;
        let now = &player.doc;
        let pass = ev.pass(now)?;
        for (id, o) in &now.objects {
            pass.world(id).with_context(|| format!("at {t:.2} s"))?;
            // Objects that are the same as at rest were checked there.
            if matches!(o.kind, Kind::Mesh { .. }) && moving.contains(id) {
                pass.object(id).with_context(|| format!("at {t:.2} s"))?;
            }
        }
    }
    Ok(())
}

/// Drops tracks whose target is gone.
pub fn prune(doc: &mut Document) {
    let mut tracks = std::mem::take(&mut doc.timeline.tracks);
    tracks.retain(|k, _| match place(k).map(|p| p.0) {
        Ok(Place::Object(o, _)) => doc.objects.contains_key(o),
        Ok(Place::Node(o, n, _)) => match doc.objects.get(o).map(|o| &o.kind) {
            Some(Kind::Mesh { nodes, .. }) => nodes.iter().any(|x| x.id == n),
            _ => false,
        },
        Ok(Place::Material(m, _)) => doc.materials.contains_key(m),
        Ok(Place::Param(p)) => doc.params.contains_key(p),
        Ok(Place::Environment(_)) => true,
        Err(_) => false,
    });
    doc.timeline.tracks = tracks;
}

/// Copies the tracks of duplicated objects.
pub fn copy(doc: &mut Document, names: &BTreeMap<String, String>, shift: &dyn Fn(&str, &str, &Track) -> Track) {
    let mut more = vec![];
    for (k, t) in &doc.timeline.tracks {
        if let Some((from, to)) = owner(k).and_then(|o| names.get_key_value(o)) {
            let rest = &k[from.len()..];
            more.push((format!("{to}{rest}"), Arc::new(shift(from, rest, t))));
        }
    }
    doc.timeline.tracks.extend(more);
}

// ---- commands ---------------------------------------------------------------------------------

/// Makes room for the time `t`.
pub fn reach(line: &mut Timeline, t: f64) {
    line.duration = line.duration.max((t * 1000.0).round() / 1000.0);
}

pub fn animate(doc: &mut Document, ev: &Evaluator, target: &str, keys: Vec<Value>, value: Option<Value>, repeat: bool) -> Result<()> {
    place(target)?;
    if keys.is_empty() && value.is_none() {
        doc.timeline.tracks.remove(target);
        return Ok(());
    }
    if !keys.is_empty() && value.is_some() {
        bail!("give either keys or value, not both");
    }
    let params = ev.pass(doc)?.params;
    let mut keys = Value::Array(keys);
    if keys.as_array().unwrap().iter().any(|k| k.get("for").is_some()) {
        keys = expr::resolve(&keys, &params)?;
    }
    for k in keys.as_array_mut().unwrap() {
        let time = k.get_mut(0).context("a key is [time, value] or [time, value, ease]")?;
        *time = expr::resolve(time, &params)?;
    }
    let mut keys: Vec<Key> = serde_json::from_value(keys)
        .map_err(|e| anyhow!("a key is [time, value] or [time, value, \"smooth|linear|in|out|back|bounce|elastic|hold\"]: {e}"))?;
    keys.sort_by(|a, b| a.0.total_cmp(&b.0));
    if keys.iter().any(|k| !(0.0..=3600.0).contains(&k.0)) || keys.windows(2).any(|w| w[1].0 - w[0].0 < 1e-6) {
        bail!("key times must be different and between 0 and 3600 seconds");
    }
    // A formula has no end of its own.
    let end = keys.last().map_or(if doc.timeline.duration > 0.0 { 0.0 } else { 4.0 }, |k| k.0);
    reach(&mut doc.timeline, end);
    doc.timeline.tracks.insert(target.into(), Arc::new(Track { keys, value, repeat }));
    Ok(())
}

/// What differs between two moments, as target and value.
fn differences(a: &Document, b: &Document) -> Result<Vec<(String, Value)>> {
    fn fields<T: Serialize>(name: &str, a: &T, b: &T, out: &mut Vec<(String, Value)>) -> Result<()> {
        let (a, b) = (serde_json::to_value(a)?, serde_json::to_value(b)?);
        let all = b.as_object().into_iter().flatten().filter(|(k, v)| a.get(k) != Some(v));
        out.extend(all.map(|(k, v)| (format!("{name}{k}"), v.clone())));
        Ok(())
    }
    let mut out = vec![];
    for (k, v) in b.params.iter().filter(|(k, v)| a.params.get(*k) != Some(v)) {
        out.push((format!("param:{k}"), v.clone()));
    }
    fields("environment:", &a.environment, &b.environment, &mut out)?;
    for (k, m) in &b.materials {
        if let Some(old) = a.materials.get(k) {
            fields(&format!("material:{k}."), old, m, &mut out)?;
        }
    }
    for (id, new) in &b.objects {
        let Some(old) = a.objects.get(id).filter(|o| *o != new) else { continue };
        fields(&format!("{id}."), &old.transform, &new.transform, &mut out)?;
        if old.visible != new.visible {
            out.push((format!("{id}.visible"), json!(new.visible)));
        }
        if let (Some(x), Some(y)) = (&old.attach, &new.attach)
            && x.offset != y.offset
        {
            out.push((format!("{id}.offset"), json!(y.offset)));
        }
        match (&old.kind, &new.kind) {
            (Kind::Light(x), Kind::Light(y)) => fields(&format!("{id}."), x, y, &mut out)?,
            (Kind::Camera(x), Kind::Camera(y)) => fields(&format!("{id}."), x, y, &mut out)?,
            (Kind::Effect(x), Kind::Effect(y)) => {
                // A natural size is a size, too, or there would be nothing to start from.
                let whole = |e: &crate::effect::Effect| crate::effect::Effect { size: Some(e.size()), ..e.clone() };
                fields(&format!("{id}."), &whole(x), &whole(y), &mut out)?
            }
            (Kind::Mesh { nodes: x, .. }, Kind::Mesh { nodes: y, .. }) => {
                for (x, y) in x.iter().zip(y).filter(|(x, y)| x.id == y.id) {
                    fields(&format!("{id}/{}.", y.id), &x.op, &y.op, &mut out)?;
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Runs commands on the moment `t` and records what they changed as keys.
pub fn pose(doc: &mut Document, ev: &Evaluator, t: f64, commands: &[Value], ease: Option<Ease>) -> Result<()> {
    if !(0.0..=3600.0).contains(&t) {
        bail!("t must be between 0 and 3600 seconds");
    }
    // Physics stays out of it: it would have to run again for every little move.
    let mut player = Player::bare(doc);
    player.go(ev, t)?;
    let before = player.doc;
    let mut after = before.clone();
    for c in commands {
        command::apply(&mut after, ev, command::parse(c)?).with_context(|| c["cmd"].as_str().unwrap_or("?").to_string())?;
    }
    let mut changes = differences(&before, &after)?;
    let mut same = before.clone();
    changes.iter().try_for_each(|(k, v)| set(&mut same, k, v.clone()))?;
    if same != after {
        bail!("pose records values that change over time (place, light, material, parameters of steps); do everything else outside of it");
    }
    if t == 0.0 {
        // The start of something that does not move is its resting value: no track needed.
        let fixed = |k: &str| !doc.timeline.tracks.keys().any(|x| x.strip_prefix(k).is_some_and(|r| r.is_empty() || r.starts_with('.')));
        let (still, moving): (Vec<_>, Vec<_>) = std::mem::take(&mut changes).into_iter().partition(|(k, _)| fixed(k));
        still.into_iter().try_for_each(|(k, v)| set(doc, &k, v))?;
        changes = moving;
        if changes.is_empty() {
            return Ok(());
        }
    }
    let line = &mut doc.timeline;
    reach(line, if line.duration > 0.0 { t } else { t.max(2.0) });
    // Where a value stood without a track is what it starts from.
    let rest: BTreeMap<String, Value> = differences(&after, &before)?.into_iter().collect();
    for (k, v) in changes {
        let rest = rest.get(&k).cloned().unwrap_or(Value::Null);
        let axis = |i: usize| format!("{k}.{}", ["x", "y", "z"][i.min(2)]);
        // Tracks of single axes win over one of the whole vector, so they get the keys.
        let split = (0..3).any(|i| line.tracks.contains_key(&axis(i)));
        let parts: Vec<(String, Value, Value)> = match &v {
            Value::Array(new) if split => {
                let changed = new.iter().enumerate().filter(|(i, x)| rest.get(*i) != Some(x));
                changed.map(|(i, x)| (axis(i), x.clone(), rest[i].clone())).collect()
            }
            _ => vec![(k, v, rest)],
        };
        for (target, v, rest) in parts {
            let track = Arc::make_mut(line.tracks.entry(target.clone()).or_default());
            if track.value.is_some() {
                bail!("{target} follows a formula; change it with animate");
            }
            if track.keys.is_empty() && t > 0.0 {
                track.put(0.0, rest, None);
            }
            track.put(t, v, ease);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Motion {
    /// Turns `amount` (1) times per `duration` (2 s) about `axis`, for ever.
    Spin,
    /// Hovers up by `amount` (0.1 m) and back, for ever.
    Float,
    /// Tilts `amount` (15) degrees to both sides about `axis`, for ever.
    Swing,
    /// Grows by `amount` (0.1 = 10 %) and back, for ever.
    Pulse,
    /// Grows from nothing (0.5 s).
    Pop,
    /// Falls from `amount` (2 m) above and bounces (0.9 s). Hidden before its start, like slide.
    Drop,
    /// Arrives from `amount` (3 m) away along `axis` (0.8 s).
    Slide,
    /// Text appears letter by letter (1.5 s).
    Type,
    /// A camera or object circles `around`, looking at it, `amount` (1) turns per `duration` (12 s).
    Orbit,
}

pub struct Move {
    pub motion: Motion,
    pub start: f64,
    pub duration: Option<f64>,
    pub amount: Option<f64>,
    pub axis: Option<char>,
    pub around: Option<[f64; 3]>,
}

/// Writes the tracks of a ready-made motion, relative to where the object rests.
pub fn motion(doc: &mut Document, ev: &Evaluator, id: &str, m: &Move) -> Result<()> {
    use Motion::*;
    let pass = ev.pass(doc)?;
    let o: Arc<Object> = doc.object(id)?.clone();
    let get = |v: &Num3| crate::doc::get3(v, &pass.params);
    let (place, home) = match &o.attach {
        Some(a) => ("offset", get(&a.offset)?),
        None => ("position", get(&o.transform.position)?),
    };
    let axis = m.axis.unwrap_or(match m.motion {
        Slide => 'x',
        Swing => 'y',
        _ => 'z',
    });
    let i = "xyz".find(axis).context("axis is x, y or z")?;
    let turn = get(&o.transform.rotation)?[i];
    let scale = get(&o.transform.scale)?;
    let (span, amount) = match m.motion {
        Spin => (2.0, 1.0),
        Float => (3.0, 0.1),
        Swing => (2.0, 15.0),
        Pulse => (1.0, 0.1),
        Pop => (0.5, 1.0),
        Drop => (0.9, 2.0),
        Slide => (0.8, 3.0),
        Type => (1.5, 1.0),
        Orbit => (12.0, 1.0),
    };
    let (span, amount) = (m.duration.unwrap_or(span), m.amount.unwrap_or(amount));
    if span <= 0.0 {
        bail!("duration must be positive");
    }
    let (a, half, b) = (m.start, m.start + span / 2.0, m.start + span);
    let grown = |k: f64| json!((scale * k).to_array());
    let round = |x: f64| (x * 1e9).round() / 1e9;
    let mut out: Vec<(String, Vec<Value>, Option<Value>, bool)> = vec![];
    let mut put = |k: &str, keys: Value, repeat: bool| out.push((format!("{id}{k}"), keys.as_array().unwrap().clone(), None, repeat));
    if matches!(m.motion, Drop | Slide) && a > 0.0 {
        put(".visible", json!([[0, false], [a, true]]), false); // not hanging in the air until its turn
    }
    match m.motion {
        Spin => put(&format!(".rotation.{axis}"), json!([[a, turn], [b, turn + 360.0 * amount, "linear"]]), true),
        Float => put(&format!(".{place}.z"), json!([[a, home.z], [half, round(home.z + amount)], [b, home.z]]), true),
        Swing => put(
            &format!(".rotation.{axis}"),
            json!([[a, turn], [a + span / 4.0, turn + amount], [a + span * 0.75, turn - amount], [b, turn]]),
            true,
        ),
        Pulse => put(".scale", json!([[a, grown(1.0)], [half, grown(1.0 + amount)], [b, grown(1.0)]]), true),
        Pop => put(".scale", json!([[a, grown(0.0)], [b, grown(1.0), "back"]]), false),
        Drop => put(&format!(".{place}.z"), json!([[a, round(home.z + amount)], [b, home.z, "bounce"]]), false),
        Slide => put(&format!(".{place}.{axis}"), json!([[a, round(home[i] - amount)], [b, home[i], "out"]]), false),
        Type => {
            let Kind::Mesh { nodes, .. } = &o.kind else { bail!("'{id}' is not a text") };
            let n = nodes.iter().find(|n| n.op_name() == "text").with_context(|| format!("'{id}' has no text step"))?;
            put(&format!("/{}.reveal", n.id), json!([[a, 0], [b, 1, "linear"]]), false);
        }
        Orbit => {
            let mut all: Option<(DVec3, DVec3)> = None;
            for k in doc.objects.keys().filter(|k| *k != id && doc.shown(k)) {
                if let Some((x, y)) = crate::inspect::world_bounds(&pass, k)? {
                    all = Some(all.map_or((x, y), |(p, q)| (p.min(x), q.max(y))));
                }
            }
            let center = m.around.map(DVec3::from).or(all.map(|(p, q)| (p + q) / 2.0)).unwrap_or(DVec3::ZERO);
            let base = o.parent.as_ref().map_or(Ok(glam::DAffine3::IDENTITY), |p| pass.world(p))?;
            let (c, d) = (base.inverse().transform_point3(center), home);
            let (r, from) = ((d - c).truncate().length(), (d.y - c.y).atan2(d.x - c.x).to_degrees());
            if r < 1e-6 {
                bail!("'{id}' stands on the point it should circle; move it away first");
            }
            let angle = format!("{:.4}+(t-{a})*{:.6}", from, 360.0 * amount / span);
            let on = |f: &str, c: f64| format!("={:.6}+{r:.6}*{f}({angle})", c);
            out.push((format!("{id}.{place}"), vec![], Some(json!([on("cos", c.x), on("sin", c.y), round(d.z)])), false));
            out.push((format!("{id}.look_at"), vec![], Some(json!(center.to_array().map(round))), false));
            reach(&mut doc.timeline, b);
        }
    }
    for (target, keys, value, repeat) in out {
        animate(doc, ev, &target, keys, value, repeat)?;
    }
    if matches!(m.motion, Type | Pop | Drop | Slide) && doc.timeline.duration < b + 1.0 {
        reach(&mut doc.timeline, b + 1.0); // time to see the result
    }
    Ok(())
}

// ---- what moves -------------------------------------------------------------------------------

/// Objects that may stand, look or be shown differently over time. All others are looked at once.
pub fn moving(doc: &Document, shapes: &HashSet<String>) -> HashSet<String> {
    let names = moving_names(doc);
    let mut out: HashSet<String> = doc.timeline.tracks.keys().filter_map(|k| owner(k)).map(String::from).chain(shapes.iter().cloned()).collect();
    let timed = |n: &Num| matches!(n, Num::Expr(e) if mentions(e, &names));
    let own = |o: &Object| {
        let t = &o.transform;
        t.position.iter().chain(&t.rotation).chain(&t.scale).chain(o.attach.iter().flat_map(|a| &a.offset)).any(timed)
    };
    out.extend(doc.objects.iter().filter(|(_, o)| own(o) || physics(o).is_some()).map(|(k, _)| k.clone()));
    // What hangs on something moving moves; a group's box follows everything in it.
    let mut holders: std::collections::HashMap<&str, Vec<&String>> = Default::default();
    for (id, o) in &doc.objects {
        let to = o.attach.as_ref().and_then(|a| a.to.object.as_ref());
        for on in o.parent.iter().chain(to).chain(o.rig.iter().map(|b| &b.id)) {
            holders.entry(on).or_default().push(id);
        }
        if let Some(to) = to.and_then(|t| doc.objects.get_key_value(t)).filter(|t| matches!(t.1.kind, Kind::Group)) {
            for below in doc.subtree(to.0) {
                if let Some((k, _)) = doc.objects.get_key_value(&below) {
                    holders.entry(k).or_default().push(id);
                }
            }
        }
    }
    let mut todo: Vec<String> = out.iter().cloned().collect();
    while let Some(id) = todo.pop() {
        for h in holders.get(id.as_str()).into_iter().flatten() {
            if out.insert((*h).clone()) {
                todo.push((*h).clone());
            }
        }
    }
    out
}

fn physics(o: &Object) -> Option<crate::sim::Body> {
    o.physics.as_ref().filter(|p| p.acts()).map(|p| p.body)
}

fn mentions(text: &str, names: &HashSet<&str>) -> bool {
    text.contains(['=', '{']) && text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| names.contains(w))
}

/// The time and all parameters that change with it.
fn moving_names(doc: &Document) -> HashSet<&str> {
    let mut names: HashSet<&str> = doc.timeline.tracks.keys().filter_map(|k| k.strip_prefix("param:")).chain(["t"]).collect();
    loop {
        let more: Vec<&str> = doc.params.iter()
            .filter(|(k, v)| !names.contains(k.as_str()) && v.as_str().is_some_and(|v| mentions(&format!("={v}"), &names)))
            .map(|(k, _)| k.as_str())
            .collect();
        if more.is_empty() {
            return names;
        }
        names.extend(more);
    }
}

/// Mesh objects whose geometry may change over time. All others are computed once.
pub fn moving_shapes(doc: &Document) -> HashSet<String> {
    let tracks = &doc.timeline.tracks;
    let names = moving_names(doc);
    let mut out: HashSet<String> = tracks
        .keys()
        .filter_map(|k| match place(k).ok()?.0 {
            Place::Node(o, ..) => Some(o.to_string()),
            _ => None,
        })
        .collect();
    for (id, o) in &doc.objects {
        if let Kind::Mesh { nodes, .. } = &o.kind
            && nodes.iter().any(|n| {
                (n.op_name() == "object" && n.op.get("space").is_none_or(|s| s != "local"))
                    || n.op.values().any(|v| match v {
                        Value::Number(_) | Value::Bool(_) => false,
                        v => mentions(&v.to_string(), &names),
                    })
            })
        {
            out.insert(id.clone());
        }
        if o.physics.as_ref().is_some_and(|p| p.brittle()) {
            out.extend(doc.subtree(id).into_iter().filter(|k| matches!(doc.objects[k].kind, Kind::Mesh { .. })));
        } else if physics(o).is_some_and(|b| b != crate::sim::Body::Solid) {
            out.insert(id.clone());
        }
    }
    loop {
        let uses = |o: &Object| command::references(o).iter().any(|r| out.contains(r));
        let more: Vec<String> = doc.objects.iter().filter(|(k, o)| !out.contains(*k) && uses(o)).map(|(k, _)| k.clone()).collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}
