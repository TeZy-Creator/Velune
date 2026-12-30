//! The document: plain data, cheap to clone (objects are shared), fully serialisable.
use crate::expr::{self, Params};
use anyhow::{Context, Result, anyhow, bail};
use glam::{DAffine3, DMat3, DQuat, DVec3, EulerRot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Document {
    /// Named numbers usable as "=name" anywhere a number is expected.
    pub params: BTreeMap<String, Value>,
    pub materials: BTreeMap<String, Material>,
    pub environment: Environment,
    pub objects: BTreeMap<String, Arc<Object>>,
    #[serde(skip_serializing_if = "is_default")]
    pub timeline: crate::anim::Timeline,
    /// Set in the copy that stands for a moment: what physics has done by then.
    #[serde(skip)]
    pub moment: Option<crate::sim::Moment>,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default)]
    pub transform: Transform,
    #[serde(default = "yes")]
    pub visible: bool,
    /// Agents may not change a locked object.
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// Keeps a part where `place` put it when the thing it sits on changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach: Option<Attach>,
    /// Joints that bend this mesh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rig: Vec<Bone>,
    /// What physics does with it while the timeline runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics: Option<crate::sim::Physics>,
    #[serde(flatten)]
    pub kind: Kind,
}

/// A joint as it stood when the mesh was bound to it, in the space of the mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bone {
    pub id: String,
    pub bind: [f64; 12],
    /// Where the bone ends; one for each joint that hangs on it.
    pub tails: Vec<[f64; 3]>,
}

/// A place on or in an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// "center", or up to three of top/bottom/left/right/front/back joined by "-" ("top-left") on the world bounding box, or "tag:NAME" for the middle of the faces with that tag.
    #[serde(default = "center")]
    pub at: String,
    /// A fixed world point instead of an object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<[f64; 3]>,
}

pub fn center() -> String {
    "center".into()
}

/// `at` of this object stays on `to`, plus `offset`, along `axes`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attach {
    pub at: String,
    pub to: Anchor,
    pub offset: Num3,
    pub axes: String,
}

impl Attach {
    pub fn mask(&self) -> DVec3 {
        DVec3::from(['x', 'y', 'z'].map(|c| self.axes.contains(c) as u8 as f64))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Kind {
    /// Geometry is always a recipe: a graph of nodes, never a dead mesh.
    Mesh { nodes: Vec<Node>, output: String },
    Group,
    Light(Light),
    Camera(Camera),
    Effect(crate::effect::Effect),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// `op` plus its parameters, kept raw so that expressions survive editing.
    #[serde(flatten)]
    pub op: Map<String, Value>,
}

impl Node {
    pub fn op_name(&self) -> &str {
        self.op.get("op").and_then(Value::as_str).unwrap_or("?")
    }
}

fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

/// A number or an "=expression" over document parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Num {
    Value(f64),
    Expr(String),
}

impl Num {
    pub fn get(&self, p: &Params) -> Result<f64> {
        match self {
            Num::Value(v) => Ok(*v),
            Num::Expr(e) => {
                let e = e.strip_prefix('=').ok_or_else(|| anyhow!("'{e}' is not a number; expressions start with ="))?;
                expr::eval(e, &mut |n| p.get(n).copied().ok_or_else(|| anyhow!("unknown parameter '{n}'")))
            }
        }
    }
}

pub type Num3 = [Num; 3];

pub fn num3(v: DVec3) -> Num3 {
    // Rounding hides float dust such as 0.30000000000000004 from people and agents.
    v.to_array().map(|x| Num::Value((x * 1e9).round() / 1e9 + 0.0))
}

pub fn get3(v: &Num3, p: &Params) -> Result<DVec3> {
    Ok(DVec3::new(v[0].get(p)?, v[1].get(p)?, v[2].get(p)?))
}

/// Relative to the parent. Rotation in degrees: about X, then Y, then Z.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Transform {
    pub position: Num3,
    pub rotation: Num3,
    pub scale: Num3,
}

impl Default for Transform {
    fn default() -> Self {
        Self { position: num3(DVec3::ZERO), rotation: num3(DVec3::ZERO), scale: num3(DVec3::ONE) }
    }
}

impl Transform {
    pub fn matrix(&self, p: &Params) -> Result<DAffine3> {
        let scale = get3(&self.scale, p)?;
        if scale.abs().min_element() < 1e-9 {
            bail!("scale must not be zero");
        }
        Ok(DAffine3::from_scale_rotation_translation(scale, euler(get3(&self.rotation, p)?), get3(&self.position, p)?))
    }
}

/// Rotate about X, then Y, then Z.
pub fn euler(deg: DVec3) -> DQuat {
    let r = deg * (std::f64::consts::PI / 180.0);
    DQuat::from_euler(EulerRot::ZYX, r.z, r.y, r.x)
}

pub fn to_euler(q: DQuat) -> DVec3 {
    let (z, y, x) = q.to_euler(EulerRot::ZYX);
    DVec3::new(x, y, z) * (180.0 / std::f64::consts::PI)
}

/// Rotation that points local -Z at `dir` with +Y up, as cameras and lights expect.
pub fn look_rotation(dir: DVec3) -> Result<DQuat> {
    let z = -dir.try_normalize().context("look_at must differ from the object's position")?;
    let up = if z.z.abs() > 0.9999 { DVec3::Y } else { DVec3::Z };
    let x = up.cross(z).normalize();
    Ok(DQuat::from_mat3(&DMat3::from_cols(x, z.cross(x), z)))
}

/// Physically based surface with an optional built-in texture. Colours are sRGB hex.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Material {
    pub color: String,
    /// Second colour of the texture: grain, mortar, veins. Default: a darker `color`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color2: Option<String>,
    pub metallic: f64,
    pub roughness: f64,
    /// Name of a built-in texture. Needs no UVs and keeps its size in metres.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    /// Metres per texture repeat.
    pub texture_scale: f64,
    /// Relief of the texture, 0..3.
    pub bump: f64,
    /// Glossy lacquer on top, 0..1: car paint, varnish, glaze.
    pub clearcoat: f64,
    pub emissive: String,
    pub emissive_strength: f64,
    pub opacity: f64,
    /// Clear like water or honey, 0..1: what is behind shows through, bent and tinted by `color` with depth.
    /// Not for thin glass: that is `opacity`.
    pub transmission: f64,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            color: "#b8b8b8".into(),
            color2: None,
            metallic: 0.0,
            roughness: 0.5,
            texture: None,
            texture_scale: 1.0,
            bump: 1.0,
            clearcoat: 0.0,
            emissive: "#000000".into(),
            emissive_strength: 0.0,
            opacity: 1.0,
            transmission: 0.0,
        }
    }
}

pub fn hex(c: &str) -> Result<[f64; 3]> {
    let bad = || anyhow!("colour '{c}' must look like #rrggbb");
    let h = c.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii()).ok_or_else(bad)?;
    let mut out = [0.0; 3];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).map_err(|_| bad())? as f64 / 255.0;
    }
    Ok(out)
}

impl Material {
    pub fn check(&self) -> Result<()> {
        hex(&self.color)?;
        hex(&self.emissive)?;
        self.color2.as_ref().map(|c| hex(c)).transpose()?;
        if let Some(t) = &self.texture
            && !t.starts_with("image:")
            && !velune_texture::NAMES.contains(&t.as_str())
        {
            bail!("no texture '{t}' (textures: {})", velune_texture::NAMES.join(", "));
        }
        if !(self.texture_scale > 1e-4 && self.texture_scale.is_finite() && (0.0..=3.0).contains(&self.bump)) {
            bail!("texture_scale must be positive and bump between 0 and 3");
        }
        let unit = [("metallic", self.metallic), ("roughness", self.roughness), ("opacity", self.opacity), ("clearcoat", self.clearcoat), ("transmission", self.transmission)];
        for (n, v) in unit {
            if !(0.0..=1.0).contains(&v) {
                bail!("{n} must be between 0 and 1");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LightKind {
    #[default]
    Sun,
    Point,
    Spot,
}

/// Shines along local -Z; use `look_at` to aim it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Light {
    pub light: LightKind,
    pub color: String,
    /// Sun: about 3 is daylight. Point and spot: candela-like, falls off with distance squared.
    pub intensity: f64,
    /// Full cone angle of a spot, degrees.
    pub angle: f64,
    /// 0 = crisp shadows, 1 = very soft.
    pub softness: f64,
}

impl Default for Light {
    fn default() -> Self {
        Self { light: LightKind::Sun, color: "#ffffff".into(), intensity: 3.0, angle: 45.0, softness: 0.3 }
    }
}

/// Looks along local -Z with +Y up; use `look_at` to aim it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Camera {
    /// Vertical field of view, degrees.
    pub fov: f64,
    /// Blur in front of and behind `focus`: 0 off, 0.5 subtle, 2 strong.
    pub aperture: f64,
    /// Distance in metres that is sharp. Default: the distance to what `look_at` aimed at, or the scene centre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<f64>,
}

impl Default for Camera {
    fn default() -> Self {
        Self { fov: 40.0, aperture: 0.0, focus: None }
    }
}

/// Sky light, sun and atmosphere. The sun gives way to a sun you add as an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Environment {
    pub sky: String,
    pub horizon: String,
    pub ground: String,
    /// Strength of the sky light.
    pub intensity: f64,
    /// A colour, or "sky" to see the sky.
    pub background: String,
    pub sun_color: String,
    /// 0 switches the sun off; 4 is a clear day.
    pub sun_intensity: f64,
    /// Where the sun stands, degrees counter-clockwise from +X; -90 is the front.
    pub sun_azimuth: f64,
    pub sun_elevation: f64,
    /// 0 = crisp shadows, 1 = very soft.
    pub sun_softness: f64,
    /// Haze per metre: 0.002 clear day, 0.03 misty.
    pub fog: f64,
    pub exposure: f64,
    /// Glow around bright things, 0..1.
    pub bloom: f64,
    /// Darkening in corners and contacts, 0..1.
    pub ao: f64,
    /// Physics: how fast things fall, m/s². The moon has 1.6.
    pub gravity: f64,
    /// Moves cloth, smoke, flames, rain and snow, m/s along the world axes. 3 is a breeze, 12 a storm.
    pub wind: [f64; 3],
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            sky: "#b4c2d2".into(),
            horizon: "#8f959b".into(),
            ground: "#4a4640".into(),
            intensity: 1.0,
            background: "#25272a".into(),
            sun_color: "#fff4e6".into(),
            sun_intensity: 3.0,
            sun_azimuth: -60.0,
            sun_elevation: 50.0,
            sun_softness: 0.5,
            fog: 0.0,
            exposure: 1.0,
            bloom: 0.15,
            ao: 0.6,
            gravity: 9.81,
            wind: [0.0; 3],
        }
    }
}

impl Environment {
    pub fn check(&self) -> Result<()> {
        [&self.sky, &self.horizon, &self.ground, &self.sun_color].into_iter().try_for_each(|c| hex(c).map(|_| ()))?;
        if self.background != "sky" {
            hex(&self.background).context("background must be a colour or \"sky\"")?;
        }
        let ok = |v: f64, max: f64| (0.0..=max).contains(&v);
        if !(ok(self.intensity, 20.0) && ok(self.sun_intensity, 100.0) && ok(self.fog, 10.0) && ok(self.exposure, 20.0)) {
            bail!("intensity, sun_intensity, fog and exposure must not be negative or extreme");
        }
        if !(ok(self.sun_softness, 1.0) && ok(self.bloom, 1.0) && ok(self.ao, 1.0)) {
            bail!("sun_softness, bloom and ao must be between 0 and 1");
        }
        if !ok(self.gravity, 100.0) || self.wind.iter().any(|w| !ok(w.abs(), 60.0)) {
            bail!("gravity must be 0 to 100 and wind at most 60 m/s");
        }
        Ok(())
    }

    /// Unit vector towards the sun.
    pub fn sun_direction(&self) -> DVec3 {
        let (a, e) = (self.sun_azimuth.to_radians(), self.sun_elevation.to_radians());
        DVec3::new(a.cos() * e.cos(), a.sin() * e.cos(), e.sin())
    }
}

impl Document {
    /// Equality that stops at shared objects.
    pub fn same(&self, other: &Document) -> bool {
        self.diff(other).is_empty()
    }

    pub fn object(&self, id: &str) -> Result<&Arc<Object>> {
        self.objects.get(id).ok_or_else(|| {
            let ids: Vec<_> = self.objects.keys().take(40).map(String::as_str).collect();
            anyhow!("no object '{id}' (objects: {})", if ids.is_empty() { "none".into() } else { ids.join(", ") })
        })
    }

    pub fn object_mut(&mut self, id: &str) -> Result<&mut Object> {
        self.object(id)?;
        Ok(Arc::make_mut(self.objects.get_mut(id).unwrap()))
    }

    pub fn shown(&self, id: &str) -> bool {
        let mut at = self.objects.get(id);
        for _ in 0..self.objects.len() {
            match at {
                Some(o) if !o.visible => return false,
                Some(o) => at = o.parent.as_ref().and_then(|p| self.objects.get(p)),
                None => break,
            }
        }
        true
    }

    /// The object and everything below it.
    pub fn subtree(&self, id: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::from([id.to_string()]);
        loop {
            let n = out.len();
            let more = self.objects.iter().filter(|(_, o)| o.parent.as_ref().is_some_and(|p| out.contains(p)));
            let more: Vec<_> = more.map(|(k, _)| k.clone()).collect();
            out.extend(more);
            if out.len() == n {
                return out;
            }
        }
    }

    /// What differs between two documents, as "object:id", "material:id", "param:name", "animation:target", "timeline", "environment".
    pub fn diff(&self, other: &Document) -> BTreeSet<String> {
        /// Walks both sorted maps together; nothing is copied for what is the same.
        fn keys<V>(kind: &str, a: &BTreeMap<String, V>, b: &BTreeMap<String, V>, same: impl Fn(&V, &V) -> bool, out: &mut BTreeSet<String>) {
            let (mut x, mut y) = (a.iter().peekable(), b.iter().peekable());
            loop {
                let (k, equal) = match (x.peek(), y.peek()) {
                    (None, None) => return,
                    (Some(p), Some(q)) if p.0 == q.0 => {
                        let r = (p.0, same(p.1, q.1));
                        (x.next(), y.next());
                        r
                    }
                    (Some(p), q) if q.is_none_or(|q| p.0 < q.0) => {
                        let k = p.0;
                        x.next();
                        (k, false)
                    }
                    _ => (y.next().unwrap().0, false),
                };
                if !equal {
                    out.insert(format!("{kind}:{k}"));
                }
            }
        }
        // Untouched objects are shared between documents, so most comparisons end at the pointer.
        fn shared<T: PartialEq>(a: &Arc<T>, b: &Arc<T>) -> bool {
            Arc::ptr_eq(a, b) || a == b
        }
        let mut out = BTreeSet::new();
        keys("object", &self.objects, &other.objects, shared, &mut out);
        keys("material", &self.materials, &other.materials, |a, b| a == b, &mut out);
        keys("param", &self.params, &other.params, |a, b| a == b, &mut out);
        keys("animation", &self.timeline.tracks, &other.timeline.tracks, shared, &mut out);
        let line = |d: &Document| (d.timeline.duration, d.timeline.fps, d.timeline.looped);
        if line(self) != line(other) {
            out.insert("timeline".into());
        }
        if self.environment != other.environment {
            out.insert("environment".into());
        }
        out
    }
}
