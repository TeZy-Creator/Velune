//! Simple physics: solids that fall, pile up and break, cloth that gets wet, liquids and taps. A whole run is computed once from the document and
//! kept; a moment of it is looked up like a moment of any other animation. The document itself never changes.
mod particles;
mod shatter;
mod surface;

use crate::anim::{self, Player};
use crate::doc::{Document, Kind};
use crate::effect::EffectKind;
use crate::eval::{Evaluator, Pass};
use crate::geom;
use crate::mesh::{Attr, Mesh};
use crate::op::{Op, V3};
use crate::rig::Skin;
use crate::select::Select;
use anyhow::{Context, Result, bail};
use glam::{DAffine3, DMat3, DQuat, DVec3, Vec3};
use particles::{Cloth, Fluid, Link, Wall, Walls};
use rapier3d::parry::bounding_volume::{Aabb, BoundingVolume};
use rapier3d::parry::shape::{TriMesh, TriMeshFlags};
use rapier3d::prelude::{
    ActiveCollisionTypes, CoefficientCombineRule, ColliderBuilder, PhysicsWorld, Pose, RigidBody, RigidBodyBuilder, RigidBodyHandle, RigidBodyType, Rotation, SharedShape, Vector as V,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Body {
    /// Stays, or follows its keys; everything visible is this by itself, and others bump into it.
    #[default]
    Fixed,
    /// Falls, rolls, piles up. A group does so in one piece.
    Solid,
    /// Sheets, flags, clothes: any mesh, fine enough by itself.
    Cloth,
    /// Fills the shape of the object at first; needs a closed one.
    Liquid,
    /// Nothing touches it.
    Ghost,
}

/// The part of a cloth that is held: by where it is at the start, or by a selection of its geometry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Pin {
    At(Hold),
    Part(Select),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Hold {
    Top,
    Bottom,
    Left,
    Right,
    Front,
    Back,
    /// The upper corners; all four of a sheet that lies flat.
    Corners,
}

impl Pin {
    /// Vertices of the finely divided mesh.
    fn verts(&self, m: &Mesh, world: DAffine3) -> Result<Vec<u32>> {
        let hold = match self {
            Pin::Part(s) => return geom::verts(s, m).context("pin"),
            Pin::At(h) => *h,
        };
        let x: Vec<DVec3> = m.pos.iter().map(|&p| world.transform_point3(p)).collect();
        let (lo, hi) = x.iter().fold((x[0], x[0]), |(a, b), &p| (a.min(p), b.max(p)));
        let e = (hi - lo).max_element() * 0.01;
        let all = 0..x.len() as u32;
        Ok(match hold {
            Hold::Top => all.filter(|&i| x[i as usize].z >= hi.z - e).collect(),
            Hold::Bottom => all.filter(|&i| x[i as usize].z <= lo.z + e).collect(),
            Hold::Left => all.filter(|&i| x[i as usize].x <= lo.x + e).collect(),
            Hold::Right => all.filter(|&i| x[i as usize].x >= hi.x - e).collect(),
            Hold::Front => all.filter(|&i| x[i as usize].y <= lo.y + e).collect(),
            Hold::Back => all.filter(|&i| x[i as usize].y >= hi.y - e).collect(),
            Hold::Corners => {
                let corners = (0..4).map(|k| DVec3::new(if k & 1 == 0 { lo.x } else { hi.x }, if k & 2 == 0 { lo.y } else { hi.y }, hi.z));
                let mut out: Vec<u32> = corners.map(|c| all.clone().min_by(|&a, &b| x[a as usize].distance_squared(c).total_cmp(&x[b as usize].distance_squared(c))).unwrap()).collect();
                out.sort_unstable();
                out.dedup();
                out
            }
        })
    }
}

/// How an object behaves while the timeline runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Physics {
    pub body: Body,
    /// Second at which it lets go. Until then it stays or follows its keys, and keeps that speed.
    pub start: f64,
    /// Weight of solids and liquids: water 1, wood 0.6, stone 2.5, steel 7.8. Lighter than 1 floats.
    pub density: f64,
    /// 0 lands dead, 0.9 a rubber ball.
    pub bounce: f64,
    /// 0 ice, 1 rubber.
    pub friction: f64,
    /// Metres per second when it lets go, along the world axes.
    pub velocity: V3,
    /// Degrees per second when it lets go, about the world axes.
    pub spin: V3,
    /// Solids, and fixed things such as a window: a fall from this height in metres, or a hit as hard as that, breaks it into shards. Glass 0.2, a pot 0.5, brick 3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breaks: Option<f64>,
    /// Cloth: 0 silk, 0.3 cotton, 1 leather, which stays dry.
    pub stiffness: f64,
    /// Cloth: what is held: top, bottom, left, right, front, back, corners, or a select such as {"tag":"collar"}. It follows the keys of the object.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<Pin>,
    /// Liquid: 0 water, 0.2 oil, 0.6 honey, 1 paste.
    pub viscosity: f64,
    /// Liquid: seconds that it keeps coming out of its shape, like a tap; `velocity` is how fast, 1 m/s down if none. 0: it is there once.
    pub pour: f64,
    /// Cloth, liquid and shards: 1 normal, 0.5 quick, 2 fine.
    pub detail: f64,
}

impl Default for Physics {
    fn default() -> Self {
        Self {
            body: Body::Fixed, start: 0.0, density: 0.6, bounce: 0.2, friction: 0.5, velocity: [0.0; 3], spin: [0.0; 3], breaks: None,
            stiffness: 0.3, pin: None, viscosity: 0.0, pour: 0.0, detail: 1.0,
        }
    }
}

impl Physics {
    /// Whether it does anything on the timeline.
    pub fn acts(&self) -> bool {
        matches!(self.body, Body::Solid | Body::Cloth | Body::Liquid) || self.brittle()
    }

    /// Whether a hit can break it.
    pub fn brittle(&self) -> bool {
        matches!(self.body, Body::Solid | Body::Fixed) && self.breaks.is_some()
    }

    fn numbers(&self) -> Result<()> {
        let limits = [("bounce", self.bounce, 0.0, 1.0), ("friction", self.friction, 0.0, 1.0), ("stiffness", self.stiffness, 0.0, 1.0), ("viscosity", self.viscosity, 0.0, 1.0),
            ("detail", self.detail, 0.1, 4.0), ("density", self.density, 0.01, 30.0), ("start", self.start, 0.0, 3600.0),
            ("breaks", self.breaks.unwrap_or(1.0), 0.02, 1000.0), ("pour", self.pour, 0.0, 3600.0)];
        for (name, v, lo, hi) in limits {
            if !(lo..=hi).contains(&v) {
                bail!("{name} must be between {lo} and {hi}");
            }
        }
        if self.velocity.iter().any(|v| v.is_nan() || v.abs() > 200.0) || self.spin.iter().any(|v| v.is_nan() || v.abs() > 20_000.0) {
            bail!("velocity is at most 200 m/s and spin 20000 degrees per second");
        }
        Ok(())
    }

    /// Refuses now what could not work when the timeline runs.
    pub fn check(&self, pass: &Pass, id: &str) -> Result<()> {
        self.numbers()?;
        let o = pass.doc.object(id)?;
        if !self.acts() {
            return Ok(());
        }
        if !o.rig.is_empty() {
            bail!("'{id}' is bent by joints; physics cannot move it too. Others do bump into it");
        }
        match (self.body, &o.kind) {
            (Body::Solid | Body::Fixed, Kind::Group) => {
                let mesh = |k: &String| matches!(pass.doc.objects[k].kind, Kind::Mesh { .. });
                let inside: Vec<String> = pass.doc.subtree(id).into_iter().filter(mesh).collect();
                if inside.is_empty() {
                    bail!("there is nothing in the group '{id}' that could fall");
                }
                if self.brittle() && !inside.iter().any(|k| pass.object(k).is_ok_and(|m| pass.closed(&m))) {
                    bail!("only closed solids break, and there is none in the group '{id}'");
                }
            }
            (_, Kind::Mesh { .. }) => {
                let found = pass.object(id)?;
                if found.1.faces.is_empty() {
                    bail!("'{id}' has no geometry");
                }
                if self.body == Body::Liquid && !pass.closed(&found) {
                    bail!("a liquid starts as a closed shape and '{id}' has holes; use a solid such as a box, cylinder or blob, or repair it");
                }
                if self.brittle() && !pass.closed(&found) {
                    bail!("only closed solids break and '{id}' has holes; give it a thickness (solidify) or repair it");
                }
                if let (Body::Cloth, Some(pin)) = (self.body, &self.pin) {
                    pin.verts(&fine(&found.1, self.detail)?, pass.world(id)?)?;
                }
            }
            _ => bail!("only meshes, and groups as solids, take part in physics; '{id}' is neither"),
        }
        Ok(())
    }
}

/// Longer runs hold their last frame.
const LONGEST: f64 = 120.0;

/// A finished run.
pub struct Sim {
    key: u64,
    fps: f64,
    /// Which run each solid thing takes part in: its body and where it is at rest.
    solids: HashMap<String, (usize, DAffine3)>,
    bodies: Vec<Fall>,
    shapes: HashMap<String, Shape>,
}

/// How a body moved away from its rest, frame by frame from `first` on.
struct Fall {
    first: usize,
    path: Vec<(DQuat, DVec3)>,
}

impl Fall {
    /// The movement away from the rest at a frame that may lie between two.
    fn at(&self, x: f64) -> Option<DAffine3> {
        let x = x - self.first as f64;
        if x < -1e-6 || self.path.is_empty() {
            return None;
        }
        let i = ((x + 1e-6) as usize).min(self.path.len() - 1);
        let (p, q) = (&self.path[i], &self.path[(i + 1).min(self.path.len() - 1)]);
        let k = (x - i as f64).clamp(0.0, 1.0);
        Some(DAffine3::from_rotation_translation(p.0.slerp(q.0, k), p.1.lerp(q.1, k)))
    }
}

/// Places of particles, frame by frame. While they rest, frames share them.
type Frames = Vec<Arc<Vec<Vec3>>>;

enum Shape {
    /// `wet`: how wet each vertex is, of 255, in frames in which any is.
    Cloth { mesh: Mesh, frames: Frames, wet: Vec<Option<Vec<u8>>> },
    Liquid { attr: Arc<Attr>, gap: f32, frames: Frames },
    /// All shards as one mesh in the space of the object, from a frame on. The bodies that move them are its bones.
    Broken { first: usize, mesh: Arc<Mesh>, skin: Skin, bodies: Vec<usize>, rest: DAffine3 },
}

/// Rounded for the eye; the physics needs fewer points.
fn round(m: Mesh) -> Result<Mesh> {
    if m.pos.len() > 12_000 { Ok(m) } else { geom::run(&Op::Subdivide { levels: 1, smooth: true, crease: None }, "", &[Arc::new(m)]) }
}

/// A document at a time of its run.
#[derive(Clone)]
pub struct Moment {
    pub sim: Arc<Sim>,
    pub t: f64,
}

impl std::fmt::Debug for Moment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} s", self.t)
    }
}

impl PartialEq for Moment {
    fn eq(&self, o: &Moment) -> bool {
        Arc::ptr_eq(&self.sim, &o.sim) && self.t == o.t
    }
}

impl Moment {
    /// Where a solid is, if physics moves it now.
    pub fn place(&self, id: &str) -> Option<DAffine3> {
        let (body, rest) = self.sim.solids.get(id)?;
        Some(self.sim.bodies[*body].at(self.t * self.sim.fps)? * *rest)
    }

    fn broken(&self, id: &str) -> Option<&Shape> {
        self.sim.shapes.get(id).filter(|s| matches!(s, Shape::Broken { first, .. } if self.t * self.sim.fps >= *first as f64 - 1e-6))
    }

    /// Which shard each vertex of a broken thing belongs to, with a key.
    pub fn shards(&self, id: &str) -> Option<(u64, Skin)> {
        let Shape::Broken { skin, .. } = self.broken(id)? else { return None };
        let mut h = DefaultHasher::new();
        ("shards", self.sim.key, id).hash(&mut h);
        Some((h.finish(), skin.clone()))
    }

    /// Matrices from the space of a broken thing to the world, shard by shard.
    pub fn bones(&self, id: &str) -> Option<Vec<DAffine3>> {
        let Shape::Broken { bodies, rest, .. } = self.broken(id)? else { return None };
        bodies.iter().map(|&b| Some(self.sim.bodies[b].at(self.t * self.sim.fps)? * *rest)).collect()
    }

    /// How wet a cloth is at each vertex of its shape now, written like the weights of two bones: the share of the second.
    pub fn damp(&self, id: &str) -> Option<Result<Skin>> {
        let Shape::Cloth { mesh, wet, .. } = self.sim.shapes.get(id)? else { return None };
        let wet = wet[((self.t * self.sim.fps).round() as usize).min(wet.len() - 1)].as_ref()?;
        // Spread over the finer mesh by the same rule as places are.
        let flat = Mesh { pos: wet.iter().map(|&w| DVec3::X * w as f64).collect(), faces: mesh.faces.clone(), clean: false };
        Some(round(flat).map(|m| Arc::new(m.pos.iter().map(|p| { let w = p.x.clamp(0.0, 255.0).round() as u8; [[0, 1, 0, 0], [255 - w, w, 0, 0]] }).collect())))
    }

    /// Geometry of cloth or a liquid now, in the space `world` of its object, and its key.
    pub fn shape(&self, ev: &Evaluator, id: &str, world: impl FnOnce() -> Result<DAffine3>) -> Option<Result<(u64, Arc<Mesh>)>> {
        let s = self.sim.shapes.get(id)?;
        if let Shape::Broken { mesh, .. } = s {
            let mesh = mesh.clone();
            return self.shards(id).map(|(key, _)| Ok((key, mesh)));
        }
        let make = || {
            let m = world()?.inverse();
            let (Shape::Cloth { frames, .. } | Shape::Liquid { frames, .. }) = s else { unreachable!() };
            let mut i = ((self.t * self.sim.fps).round() as usize).min(frames.len() - 1);
            while i > 0 && Arc::ptr_eq(&frames[i], &frames[i - 1]) {
                i -= 1;
            }
            let mut h = DefaultHasher::new();
            ("moment", self.sim.key, id, i, m.to_cols_array().map(f64::to_bits)).hash(&mut h);
            let key = h.finish();
            let mesh = ev.cached(key, || {
                let mut out = match s {
                    Shape::Cloth { mesh, .. } => {
                        round(Mesh { pos: frames[i].iter().map(|p| p.as_dvec3()).collect(), faces: mesh.faces.clone(), clean: false })?
                    }
                    Shape::Liquid { attr, gap, .. } => surface::surface(&frames[i], *gap, attr)?,
                    Shape::Broken { .. } => unreachable!(),
                };
                out.transform(&m);
                Ok(out)
            })?;
            Ok((key, mesh))
        };
        Some(make())
    }

    pub fn liquid(&self, id: &str) -> bool {
        matches!(self.sim.shapes.get(id), Some(Shape::Liquid { .. }))
    }

    /// Ids of solids, cloth and liquids that physics has in hand now.
    pub fn holds(&self, id: &str) -> bool {
        self.sim.shapes.get(id).is_some_and(|s| !matches!(s, Shape::Broken { .. })) || self.place(id).is_some()
    }
}

/// The explosion that an object is.
fn blast(o: &crate::doc::Object) -> Option<&crate::effect::Effect> {
    match &o.kind {
        Kind::Effect(e) if e.effect == EffectKind::Explosion && o.visible => Some(e),
        _ => None,
    }
}

pub fn any(doc: &Document) -> bool {
    doc.timeline.duration > 0.0 && doc.objects.values().any(|o| o.physics.as_ref().is_some_and(Physics::acts))
}

/// Fingerprint of all that a run depends on. Looks, lights and cameras do not count.
fn print(doc: &Document) -> Result<u64> {
    let mut h = DefaultHasher::new();
    let held = |id: &String| doc.objects.values().any(|o| o.parent.as_ref() == Some(id) || o.attach.as_ref().is_some_and(|a| a.to.object.as_ref() == Some(id)));
    for (id, o) in &doc.objects {
        if matches!(o.kind, Kind::Mesh { .. } | Kind::Group) || blast(o).is_some() || held(id) {
            (id, o.visible).hash(&mut h);
            serde_json::to_string(&(&o.parent, &o.transform, &o.attach, &o.rig, &o.kind, &o.physics))?.hash(&mut h);
            for (k, t) in doc.timeline.tracks.range(id.clone()..).take_while(|(k, _)| k.starts_with(id.as_str())).filter(|(k, _)| anim::owner(k) == Some(id)) {
                (k, serde_json::to_string(t)?).hash(&mut h);
            }
        }
    }
    let line = &doc.timeline;
    let general = line.tracks.iter().filter(|(k, _)| k.starts_with("param:") || k.starts_with("environment:gravity") || k.starts_with("environment:wind"));
    serde_json::to_string(&(&doc.params, line.duration, line.fps, doc.environment.gravity, doc.environment.wind, general.collect::<Vec<_>>()))?.hash(&mut h);
    Ok(h.finish())
}

/// The run of a document: known already, or computed now.
pub fn of(ev: &Evaluator, doc: &Document) -> Result<Arc<Sim>> {
    let key = print(doc)?;
    // Held while computing, so that nobody computes the same twice.
    let mut known = ev.sims.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = known.iter().position(|s| s.key == key) {
        let s = known.remove(i);
        known.push(s.clone());
        return Ok(s);
    }
    let sim = Arc::new(run(ev, doc, key).context("physics")?);
    known.push(sim.clone());
    if known.len() > 3 {
        known.remove(0);
    }
    Ok(sim)
}

// ---- between here and there ---------------------------------------------------------------------

fn to(v: DVec3) -> V {
    V::from_array(v.as_vec3().to_array())
}
fn back(v: V) -> Vec3 {
    Vec3::from_array(v.to_array())
}

/// The turn and move in a matrix that led from `rest` here. shortcut: growing and shrinking is lost, so an obstacle keeps its size.
fn pose(rest: DAffine3, now: DAffine3) -> Pose {
    let m = now * rest.inverse();
    let x = m.matrix3.x_axis.normalize_or(DVec3::X);
    let z = x.cross(m.matrix3.y_axis).normalize_or(DVec3::Z);
    let q = DQuat::from_mat3(&DMat3::from_cols(x, z.cross(x), z)).normalize();
    Pose::from_parts(to(m.translation), Rotation::from_xyzw(q.x as f32, q.y as f32, q.z as f32, q.w as f32))
}

fn between(a: &Pose, b: &Pose, k: f32) -> Pose {
    if k >= 1.0 { *b } else { Pose::from_parts(a.translation.lerp(b.translation, k), a.rotation.slerp(b.rotation, k)) }
}

/// Splits faces until the mesh can fold: about 40 edges across.
fn fine(m: &Mesh, detail: f64) -> Result<Mesh> {
    let want = m.area().sqrt() / (40.0 * detail);
    let mut m = m.clone();
    for _ in 0..8 {
        let edges = m.edges();
        let mean = edges.list.iter().map(|e| m.pos[e.0 as usize].distance(m.pos[e.1 as usize])).sum::<f64>() / edges.len().max(1) as f64;
        if mean <= want * 1.4 || m.pos.len() > 20_000 {
            break;
        }
        m = geom::run(&Op::Subdivide { levels: 1, smooth: false, crease: None }, "", &[Arc::new(m)])?;
    }
    Ok(m)
}

/// Triangles in world space.
struct Soup {
    pos: Vec<V>,
    tris: Vec<[u32; 3]>,
    closed: bool,
    volume: f32,
}

impl Soup {
    fn new(m: &Mesh, world: DAffine3, closed: bool) -> Soup {
        let mut tris: Vec<[u32; 3]> = m.triangles().into_iter().map(|t| t.0).collect();
        if world.matrix3.determinant() < 0.0 {
            tris.iter_mut().for_each(|t| t.reverse());
        }
        Soup { pos: m.pos.iter().map(|&p| to(world.transform_point3(p))).collect(), tris, closed, volume: (m.volume() * world.matrix3.determinant()).abs() as f32 }
    }

    fn mesh(&self) -> Result<TriMesh> {
        let flags = if self.closed { TriMeshFlags::ORIENTED } else { TriMeshFlags::empty() };
        TriMesh::with_flags(self.pos.clone(), self.tris.clone(), flags).map_err(|e| anyhow::anyhow!("{e}"))
    }

    fn append(&mut self, o: &Soup) {
        let n = self.pos.len() as u32;
        self.pos.extend(&o.pos);
        self.tris.extend(o.tris.iter().map(|t| t.map(|i| i + n)));
    }

    /// A true ball rolls better than its facets.
    fn ball(&self) -> Option<(V, f32)> {
        let (lo, hi) = self.pos.iter().fold((self.pos[0], self.pos[0]), |(a, b), &p| (a.min(p), b.max(p)));
        let (c, r) = ((lo + hi) / 2.0, (hi - lo).max_element() / 2.0);
        (self.pos.len() >= 40 && self.pos.iter().all(|p| (p.distance(c) - r).abs() < r * 0.01)).then_some((c, r))
    }

    /// Around everything, from a limited number of points: more corners only cost time.
    fn hull(&self) -> Option<SharedShape> {
        if self.pos.len() <= 100 {
            return SharedShape::convex_hull(&self.pos);
        }
        let far = |k: usize| {
            let z = 1.0 - (2 * k + 1) as f32 / 100.0;
            let (s, c) = (k as f32 * 2.399_963).sin_cos();
            let d = V::new(c * (1.0 - z * z).sqrt(), s * (1.0 - z * z).sqrt(), z);
            *self.pos.iter().max_by(|a, b| a.dot(d).total_cmp(&b.dot(d))).unwrap()
        };
        SharedShape::convex_hull(&(0..100).map(far).collect::<Vec<_>>()).or_else(|| SharedShape::convex_hull(&self.pos))
    }

    /// What the solver of solids gets: moving things must be made of convex parts. Finding these takes long, so things of
    /// the same shape (`key`), size and tilt in space share `known` ones, given at the origin of the object.
    fn collider(&self, moves: bool, world: DAffine3, key: u64, known: &mut Parts) -> Result<ColliderBuilder> {
        if let Some((c, r)) = self.ball() {
            return Ok(ColliderBuilder::ball(r).translation(c));
        }
        if let Some(hull) = self.hull() {
            let share = self.volume / hull.mass_properties(1.0).mass().max(1e-12);
            if (self.closed && share > 0.95) || (moves && (!self.closed || share > 0.85)) {
                return Ok(ColliderBuilder::new(hull));
            }
        }
        if moves {
            let scale = world.matrix3.x_axis.length();
            let even = [world.matrix3.y_axis, world.matrix3.z_axis].iter().all(|a| (a.length() / scale - 1.0).abs() < 1e-6) && world.matrix3.determinant() > 0.0;
            let turn = pose(DAffine3::from_scale(DVec3::splat(scale)), world);
            let make = |p: &Pose| {
                let pos: Vec<V> = self.pos.iter().map(|x| p.inverse_transform_point(*x)).collect();
                if self.closed { convex(&pos, &self.tris) } else { None }.unwrap_or_else(|| SharedShape::convex_decomposition(&pos, &self.tris))
            };
            if !even {
                return Ok(ColliderBuilder::new(make(&Pose::IDENTITY)));
            }
            let shape = known.entry((key, (scale * 1e6) as u64)).or_insert_with(|| make(&turn));
            return Ok(ColliderBuilder::new(shape.clone()).position(turn));
        }
        Ok(ColliderBuilder::new(SharedShape::new(self.mesh()?)))
    }
}

/// A closed solid as hulls that together cover little more than itself: cut into cells, and those that are still hollow once more.
fn convex(pos: &[V], tris: &[[u32; 3]]) -> Option<SharedShape> {
    let attr = Arc::new(Attr::default());
    let faces = tris.iter().map(|t| crate::mesh::Face { v: t[..].into(), attr: attr.clone() }).collect();
    let whole = Mesh { pos: pos.iter().map(|&p| back(p).as_dvec3()).collect(), faces, clean: false };
    let (lo, hi) = whole.bounds()?;
    // Hit from far away, all cells are about as big.
    let far = hi + (hi - lo) * 1e3;
    let hull = |m: &Mesh| Soup::new(m, DAffine3::IDENTITY, true).hull();
    let volume = |h: &SharedShape| h.mass_properties(1.0).mass() as f64;
    // More hulls fit better, and take longer in every step.
    let slack = volume(&hull(&whole)?) * 0.006;
    let mut done = vec![];
    let mut todo = vec![whole];
    for (round, count) in [10, 3, 3].into_iter().enumerate() {
        let cells = todo.iter().flat_map(|m| shatter::shatter(std::slice::from_ref(m), &[true], far, count, 60)).flatten().map(|p| p.1);
        let mut next = vec![];
        for m in cells {
            let hull = hull(&m)?;
            if volume(&hull) - m.volume() < slack || round == 2 { done.push((Pose::IDENTITY, hull)) } else { next.push(m) }
        }
        todo = next;
    }
    Some(SharedShape::compound(done))
}

type Parts = HashMap<(u64, u64), SharedShape>;

/// Something that keys move: where it was at rest and which matrix it follows now.
struct Follower {
    id: String,
    bone: Option<usize>,
    rest: DAffine3,
    handle: RigidBodyHandle,
    was: Pose,
    now: Pose,
    /// Its walls.
    walls: std::ops::Range<usize>,
    /// Index of the body that takes over at a frame.
    lets_go: Option<(usize, usize)>,
}

impl Follower {
    fn matrix(&self, pass: &Pass) -> Result<DAffine3> {
        match self.bone {
            Some(b) => Ok(pass.bones(&self.id)?[b]),
            None => pass.world(&self.id),
        }
    }
}

/// Cloth or liquid of one object among all particles.
struct Part {
    id: String,
    /// Its particles, and where they are at rest in its space.
    own: Vec<usize>,
    local: Vec<DVec3>,
    first: usize,
    velocity: V,
    /// Particles that stay held after the start.
    pins: Vec<usize>,
    cloth: bool,
    tap: Option<Tap>,
}

/// Liquid that keeps coming, layer after layer.
struct Tap {
    /// Places in a layer, in the space of the object.
    layer: Vec<DVec3>,
    /// Metres between layers, and how far the last one has come.
    every: f32,
    gone: f32,
    until: usize,
    thick: f32,
    mass: f32,
    rest: DAffine3,
}

impl Tap {
    /// What came out during a step that ends now, with the object at `now`.
    fn run(&mut self, fluid: &mut Fluid, own: &mut Vec<usize>, now: DAffine3, velocity: V, dt: f32) {
        let turn = pose(self.rest, now).rotation;
        let v = turn * velocity;
        self.gone += v.length() * dt;
        while self.gone >= self.every {
            self.gone -= self.every;
            // Every other layer stands in the gaps of the one before, as liquids do.
            let side = v.any_orthonormal_vector() * fluid.gap * if (fluid.x.len() / self.layer.len()).is_multiple_of(2) { 0.2 } else { -0.2 };
            for p in &self.layer {
                own.push(fluid.x.len());
                fluid.x.push(to(now.transform_point3(*p)) + v.normalize_or_zero() * self.gone + side);
                fluid.v.push(v);
                fluid.held.push(false);
                fluid.thick.push(self.thick);
                fluid.mass.push(self.mass);
                fluid.rest = 0.0;
            }
        }
    }
}

/// Something that a hit can break.
struct Brittle {
    id: String,
    body: usize,
    /// It breaks when hit as hard as by a fall at this speed.
    limit: f32,
    members: Vec<String>,
    walls: std::ops::Range<usize>,
}

/// A hit: where, how fast in terms of the thing that was hit, and what else took part.
struct Hit {
    at: V,
    speed: f32,
    other: Option<RigidBodyHandle>,
}

/// Where a body is and how it moves.
#[derive(Clone, Copy)]
struct State {
    pose: Pose,
    center: V,
    v: V,
    w: V,
}

impl State {
    fn of(b: &RigidBody) -> State {
        State { pose: *b.position(), center: b.center_of_mass(), v: b.linvel(), w: b.angvel() }
    }

    fn at(&self, p: V) -> V {
        self.v + self.w.cross(p - self.center)
    }
}

/// The hardest hit that a body took in the last step. `before`: everything as it was then. A thing that only lies on it does not count,
/// however heavy, because it does not come closer.
fn hit(world: &PhysicsWorld, body: RigidBodyHandle, before: &HashMap<RigidBodyHandle, State>) -> Option<Hit> {
    let own = before.get(&body)?;
    let after = State::of(&world.bodies[body]);
    let mass = world.bodies[body].mass();
    let mut hardest: Option<Hit> = None;
    for &c in world.bodies[body].colliders() {
        for pair in world.contact_pairs_with(c) {
            let first = pair.collider1 == c;
            let other = world.colliders[if first { pair.collider2 } else { pair.collider1 }].parent();
            let state = other.and_then(|o| before.get(&o));
            let state_after = other.map(|o| State::of(&world.bodies[o]));
            let share = other.map(|o| &world.bodies[o]).filter(|o| o.is_dynamic()).map_or(1.0, |o| (o.mass() / (o.mass() + mass)).sqrt());
            let a = &world.colliders[pair.collider1];
            let place = a.parent().and_then(|p| Some(before.get(&p)?.pose * *a.position_wrt_parent()?)).unwrap_or(*a.position());
            for m in pair.manifolds() {
                let place = m.subshape_pos1().map_or(place, |s| place * *s);
                let n = if first { m.data.normal } else { -m.data.normal };
                for p in &m.points {
                    let at = place * p.local_p1;
                    let speed = (own.at(at) - state.map_or(V::ZERO, |s| s.at(at))).dot(n);
                    let left = (after.at(at) - state_after.map_or(V::ZERO, |s| s.at(at))).dot(n);
                    // Contacts are known before things touch; those count that did so in this step, or that already threw them back.
                    if p.dist > speed * world.integration_parameters.dt + 1e-3 && left > speed * 0.5 {
                        continue;
                    }
                    let speed = speed * share;
                    if speed > hardest.as_ref().map_or(0.0, |h| h.speed) {
                        hardest = Some(Hit { at, speed, other });
                    }
                }
            }
        }
    }
    hardest
}

fn run(ev: &Evaluator, doc: &Document, key: u64) -> Result<Sim> {
    let fps = doc.timeline.fps as f64;
    let count = doc.timeline.frames().min((LONGEST * fps) as usize);
    let mut player = Player::bare(doc);
    player.go(ev, 0.0)?;
    let begin = player.doc.clone();
    let pass = ev.pass(&begin)?;
    let shapes = anim::moving_shapes(doc);
    let moving = anim::moving(doc, &shapes);
    let of = |id: &str| begin.objects[id].physics.clone().unwrap_or_default();
    let first = |p: &Physics| ((p.start * fps).round() as usize).min(count - 1);

    // Who is what: a solid takes along everything inside it.
    let mut owner: BTreeMap<&String, &String> = BTreeMap::new();
    for (id, o) in begin.objects.iter().filter(|(id, _)| begin.shown(id)) {
        let (mut at, mut root) = (Some((id, o)), None);
        while let Some((k, o)) = at {
            if o.physics.as_ref().is_some_and(|p| p.body == Body::Solid || p.brittle()) {
                root = Some(k);
            }
            at = o.parent.as_ref().and_then(|p| begin.objects.get_key_value(p));
        }
        if let Some(r) = root {
            owner.insert(id, r);
        }
    }

    let mut world = PhysicsWorld::new();
    let mut walls = Walls { all: vec![], floor: 0.0, tick: 0, way: 0.0 };
    let mut followers: Vec<Follower> = vec![];
    // Without a handle: it is broken, and its shards go on for it.
    let mut bodies: Vec<(Option<RigidBodyHandle>, Fall)> = vec![];
    let mut brittle: Vec<Brittle> = vec![];
    let mut solids = HashMap::new();
    let mut still: Vec<(Soup, f32)> = vec![];
    let mut groups: BTreeMap<&String, Vec<&String>> = BTreeMap::new();
    let (mut sheets, mut pools) = (vec![], vec![]);
    let mut lowest = f64::MAX;
    let mut known = Parts::new();
    let soup = |id: &str| -> Result<Soup> {
        let found = pass.object(id)?;
        Ok(Soup::new(&found.1, pass.world(id)?, pass.closed(&found)))
    };
    let feel = |c: ColliderBuilder, p: &Physics| {
        c.friction(p.friction as f32).restitution(p.bounce as f32).restitution_combine_rule(CoefficientCombineRule::Max).density(p.density as f32 * 1000.0)
    };
    for (id, o) in begin.objects.iter().filter(|(id, _)| begin.shown(id)) {
        let p = of(id);
        if p.acts() && let Some((lo, _)) = crate::inspect::world_bounds(&pass, id)? {
            lowest = lowest.min(lo.z);
        }
        if let Some(root) = owner.get(id) {
            groups.entry(root).or_default().push(id);
            continue;
        }
        let Kind::Mesh { .. } = o.kind else { continue };
        // An object that is broken now is no obstacle.
        let Ok((_, mesh)) = pass.object(id) else { continue };
        if mesh.faces.is_empty() {
            continue;
        }
        match p.body {
            Body::Cloth => sheets.push((id, p)),
            Body::Liquid => pools.push((id, p)),
            Body::Ghost => {}
            _ if !moving.contains(id) => {
                let s = soup(id)?;
                world.insert_collider(feel(s.collider(false, DAffine3::IDENTITY, 0, &mut known)?, &p), None);
                still.push((s, p.friction as f32));
            }
            _ => {
                // A thing bent by joints is one stiff piece per joint here.
                let bones = pass.bones(id)?;
                let skin = pass.skin(id, pass.object(id)?.0, &mesh)?;
                let pieces: Vec<(Option<usize>, Soup, DAffine3)> = match skin {
                    None => vec![(None, soup(id)?, pass.world(id)?)],
                    Some((_, skin)) => {
                        let strongest = |v: u32| { let [b, w] = skin[v as usize]; b[(0..4).max_by_key(|&k| w[k]).unwrap()] as usize };
                        (0..bones.len()).filter_map(|b| {
                            let mut own = (*mesh).clone();
                            own.faces.retain(|f| f.v.iter().any(|&v| strongest(v) == b));
                            own.clean();
                            (!own.faces.is_empty()).then(|| (Some(b), Soup::new(&own, bones[b], false), bones[b]))
                        }).collect()
                    }
                };
                for (bone, s, rest) in pieces {
                    let handle = world.insert_body(RigidBodyBuilder::kinematic_position_based());
                    let c = feel(s.collider(false, DAffine3::IDENTITY, 0, &mut known)?, &p);
                    world.colliders.insert_with_parent(c, handle, &mut world.bodies);
                    let at = walls.all.len();
                    walls.all.push(Wall { mesh: s.mesh()?, closed: s.closed, friction: p.friction as f32, body: None, was: Pose::IDENTITY, now: Pose::IDENTITY, moved: 0 });
                    followers.push(Follower { id: id.clone(), bone, rest, handle, was: Pose::IDENTITY, now: Pose::IDENTITY, walls: at..at + 1, lets_go: None });
                }
            }
        }
    }
    for (root, members) in groups {
        let p = of(root);
        let rest = pass.world(root)?;
        let handle = world.insert_body(RigidBodyBuilder::dynamic().ccd_enabled(true).linear_damping(0.02).angular_damping(0.1));
        let at = walls.all.len();
        let mut closed = vec![];
        for id in members {
            if !matches!(begin.objects[id].kind, Kind::Mesh { .. }) || pass.object(id)?.1.faces.is_empty() {
                continue;
            }
            // Parts attached to others would follow boxes that grow when they turn; here they are simply stuck.
            if *id == *root || begin.objects[id].attach.is_some() {
                solids.insert(id.clone(), (bodies.len(), pass.world(id)?));
            }
            let s = soup(id)?;
            // Two things that keys move meet, too, if one of them can break.
            let all = if p.brittle() { ActiveCollisionTypes::all() } else { ActiveCollisionTypes::default() };
            let shape = s.collider(true, pass.world(id)?, pass.object(id)?.0, &mut known)?;
            let shape = feel(shape, &p).active_collision_types(all);
            let shape = if s.closed { shape.mass(s.volume * p.density as f32 * 1000.0) } else { shape };
            world.colliders.insert_with_parent(shape, handle, &mut world.bodies);
            closed.push(id.clone());
            walls.all.push(Wall { mesh: s.mesh()?, closed: s.closed, friction: p.friction as f32, body: Some(handle), was: Pose::IDENTITY, now: Pose::IDENTITY, moved: 0 });
        }
        solids.insert(root.clone(), (bodies.len(), rest));
        if let Some(height) = p.breaks {
            brittle.push(Brittle { id: root.clone(), body: bodies.len(), limit: (2.0 * 9.81 * height as f32).sqrt(), members: closed, walls: at..walls.all.len() });
        }
        // A fixed one waits for ever, or until it is hit.
        let first = if p.body == Body::Fixed { usize::MAX } else { first(&p) };
        if first > 0 {
            world.bodies[handle].set_body_type(RigidBodyType::KinematicPositionBased, false);
            followers.push(Follower { id: root.clone(), bone: None, rest, handle, was: Pose::IDENTITY, now: Pose::IDENTITY, walls: at..walls.all.len(), lets_go: Some((first, bodies.len())) });
        } else {
            release(&mut world, handle, &p);
        }
        bodies.push((Some(handle), Fall { first, path: vec![] }));
    }
    let settle: f32 = 1e-4;
    walls.floor = lowest.min(0.0) as f32 - if lowest < 0.0 { settle } else { 0.0 };
    world.insert_collider(ColliderBuilder::new(SharedShape::halfspace(V::Z)).translation(V::Z * walls.floor).friction(0.5).restitution_combine_rule(CoefficientCombineRule::Max), None);

    // Still things are one wall per kind: one search instead of hundreds.
    let mut same: Vec<(Soup, f32)> = vec![];
    for (s, f) in still {
        match same.iter_mut().find(|(x, y)| x.closed == s.closed && *y == f) {
            Some((all, _)) => all.append(&s),
            None => same.push((s, f)),
        }
    }
    let grains = !sheets.is_empty() || !pools.is_empty();
    if grains {
        for (s, friction) in same {
            walls.all.push(Wall { mesh: s.mesh()?, closed: s.closed, friction, body: None, was: Pose::IDENTITY, now: Pose::IDENTITY, moved: 0 });
        }
    }

    let (mut cloth, mut fluid) = (Cloth::default(), Fluid::default());
    let mut parts: Vec<Part> = vec![];
    let mut results: Vec<Shape> = vec![];
    for (id, p) in sheets {
        let mesh = fine(&pass.object(id)?.1, p.detail)?;
        let m = pass.world(id)?;
        let at = cloth.x.len();
        let x: Vec<V> = mesh.pos.iter().map(|&q| to(m.transform_point3(q))).collect();
        let dist = |a: u32, b: u32| x[a as usize].distance(x[b as usize]);
        let edges = mesh.edges();
        let mean = edges.list.iter().map(|e| dist(e.0, e.1)).sum::<f32>() / edges.len().max(1) as f32;
        let link = |a: u32, b: u32, firm: f32, skin: bool| Link { a: a + at as u32, b: b + at as u32, len: dist(a, b), firm, skin };
        cloth.links.extend(edges.list.iter().map(|e| link(e.0, e.1, 1.0, true)));
        // Across every quad and every edge between triangles: this resists shear and bending.
        let bend = (0.0015 * 400f64.powf(p.stiffness)) as f32;
        for f in mesh.faces.iter().filter(|f| f.v.len() == 4) {
            cloth.links.extend([link(f.v[0], f.v[2], 0.2, true), link(f.v[1], f.v[3], 0.2, false)]);
        }
        for ((a, b), u) in edges.iter() {
            if let [x, y] = u {
                let far = |f: usize| mesh.faces[f].v.iter().copied().filter(|&v| v != a && v != b).collect::<Vec<_>>();
                let (p, q) = (far(x.face()), far(y.face()));
                // For quads the corners opposite each other, straight across the edge.
                for &i in &p {
                    if let Some(&j) = q.iter().max_by(|&&j, &&k| dist(i, j).total_cmp(&dist(i, k))) {
                        cloth.links.push(link(i, j, bend.min(0.9), false));
                    }
                }
            }
        }
        cloth.tris.extend(mesh.triangles().into_iter().map(|t| t.0.map(|i| i + at as u32)));
        let pins = p.pin.as_ref().map_or(Ok(vec![]), |s| s.verts(&mesh, m))?.into_iter().map(|v| v as usize + at).collect();
        let n = x.len();
        cloth.v.resize(at + n, V::ZERO);
        cloth.held.resize(at + n, true);
        cloth.grip.resize(at + n, p.friction as f32);
        cloth.soak.resize(at + n, 1.0 - p.stiffness as f32);
        cloth.skin.resize(at + n, (mean * 0.3).max(1e-4));
        cloth.rest.extend(&x);
        cloth.x.extend(x);
        parts.push(Part { id: id.clone(), own: (at..at + n).collect(), local: mesh.pos.clone(), first: first(&p), velocity: V::from_array(p.velocity.map(|v| v as f32)), pins, cloth: true, tap: None });
        results.push(Shape::Cloth { mesh, frames: vec![], wet: vec![] });
    }
    cloth.finish();
    // How a tap runs: its speed, and the area it comes out of.
    let stream = |mesh: &Mesh, p: &Physics| {
        let v = Some(DVec3::from(p.velocity)).filter(|v| v.length() > 1e-3).unwrap_or(DVec3::NEG_Z);
        let along = mesh.pos.iter().map(|x| x.dot(v.normalize()));
        let (lo, hi) = along.fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)));
        (v, mesh.volume().abs() / (hi - lo).max(1e-9))
    };
    if !pools.is_empty() {
        let mut volume = 0.0;
        let mut detail: f64 = 0.0;
        for (id, p) in &pools {
            let mut mesh = (*pass.object(id)?.1).clone();
            mesh.transform(&pass.world(id)?);
            let (v, area) = stream(&mesh, p);
            volume += if p.pour > 0.0 { area * v.length() * p.pour.min(doc.timeline.duration - p.start).max(1.0 / fps) } else { mesh.volume().abs() };
            detail = detail.max(p.detail);
        }
        fluid.gap = (volume / (5000.0 * detail)).cbrt() as f32;
    }
    for (id, p) in pools {
        let m = pass.world(id)?;
        let mut mesh = (*pass.object(id)?.1).clone();
        let attr = mesh.faces[0].attr.clone();
        mesh.transform(&m);
        let gap = fluid.gap as f64;
        let inner = surface::fill(&mesh, gap);
        let back = m.inverse();
        let mass = (gap.powi(3) * p.density.max(1.0) * 1000.0) as f32;
        results.push(Shape::Liquid { attr, gap: fluid.gap, frames: vec![] });
        if p.pour > 0.0 {
            // One particle for each square across the stream, in the middle of the shape.
            let (v, area) = stream(&mesh, &p);
            let n = v.normalize();
            let (a, b) = n.any_orthonormal_pair();
            let middle = mesh.bounds().map_or(DVec3::ZERO, |(lo, hi)| (lo + hi) / 2.0);
            let mut squares: Vec<(i64, i64)> = inner.iter().map(|q| *q - middle).map(|q| ((q.dot(a) / gap).round() as i64, (q.dot(b) / gap).round() as i64)).collect();
            squares.sort_unstable();
            squares.dedup();
            if squares.is_empty() {
                squares.push((0, 0));
            }
            let layer: Vec<DVec3> = squares.into_iter().map(|(i, j)| back.transform_point3(middle + (a * i as f64 + b * j as f64) * gap)).collect();
            // So far apart that as much comes out as should, but always a stream and never a crowd.
            let every = (gap * gap * layer.len() as f64 / area).clamp(0.9, 1.3) * gap;
            let first = first(&p);
            let until = first + (p.pour * fps).round() as usize;
            let tap = Tap { layer, every: every as f32, gone: every as f32, until, thick: p.viscosity as f32, mass, rest: m };
            parts.push(Part { id: id.clone(), own: vec![], local: vec![], first, velocity: to(v), pins: vec![], cloth: false, tap: Some(tap) });
            continue;
        }
        // Not inside of walls, where they would burst out.
        let free = |q: &DVec3| walls.all.iter().all(|w| {
            use rapier3d::parry::query::PointQuery;
            w.mesh.project_local_point_with_max_dist(to(*q), false, fluid.gap * 0.35).is_none() && !(w.closed && w.mesh.project_local_point(to(*q), false).is_inside)
        });
        let world_points: Vec<DVec3> = inner.into_iter().filter(free).collect();
        if world_points.is_empty() {
            bail!("the liquid '{id}' is too small next to the others, or inside something solid");
        }
        let (at, n) = (fluid.x.len(), world_points.len());
        fluid.x.extend(world_points.iter().map(|&q| to(q)));
        fluid.v.resize(at + n, V::ZERO);
        fluid.held.resize(at + n, true);
        fluid.thick.resize(at + n, p.viscosity as f32);
        fluid.mass.resize(at + n, mass);
        parts.push(Part { id: id.clone(), own: (at..at + n).collect(), local: world_points.into_iter().map(|q| back.transform_point3(q)).collect(), first: first(&p), velocity: V::from_array(p.velocity.map(|v| v as f32)), pins: vec![], cloth: false, tap: None });
    }
    // Explosions, by the frame in which they go off.
    let blasts: Vec<(usize, &String, f32, f32)> = begin.objects.iter().filter(|(id, _)| begin.shown(id)).filter_map(|(id, o)| {
        let e = blast(o)?;
        Some(((e.start * fps).round() as usize, id, e.size().into_iter().fold(0.0, f64::max) as f32 * 0.6, e.amount as f32))
    }).collect();

    let mut lifts: Vec<(RigidBodyHandle, Lift)> = vec![];
    let wet = parts.iter().any(|p| !p.cloth);
    if wet {
        for (id, (body, _)) in solids.iter().filter(|(id, _)| of(id).body == Body::Solid) {
            let Some(handle) = bodies[*body].0 else { continue };
            lifts.push((handle, Lift { volume: world.bodies[handle].mass() / (of(id).density as f32 * 1000.0), got: 0.0 }));
        }
        lifts.sort_by_key(|l| l.0.into_raw_parts());
    }

    let timed = !doc.timeline.tracks.is_empty() || followers.iter().any(|f| f.lets_go.is_none());
    let frame = 1.0 / fps as f32;
    let mut last = frame;
    let mut broken: HashMap<String, Shape> = HashMap::new();
    let mut before: HashMap<RigidBodyHandle, State> = HashMap::new();
    // Many things that break get fewer shards each, or their heap would take all the time.
    let share = (900 / brittle.len().max(1)).clamp(5, 63);
    for f in 0..count {
        for (handle, fall) in &mut bodies {
            if let Some(handle) = handle && f >= fall.first {
                let p = world.bodies[*handle].position();
                let (q, t) = (p.rotation.to_array().map(|x| x as f64), back(p.translation).as_dvec3());
                fall.path.push((DQuat::from_array(q).normalize(), t));
            }
        }
        for (p, r) in parts.iter().zip(&mut results) {
            let (Shape::Cloth { frames, .. } | Shape::Liquid { frames, .. }) = r else { continue };
            let x = if p.cloth { &cloth.x } else { &fluid.x };
            let now: Vec<Vec3> = p.own.iter().map(|&i| back(x[i])).collect();
            frames.push(match frames.last() {
                Some(f) if **f == now => f.clone(),
                _ => Arc::new(now),
            });
            if let Shape::Cloth { wet, .. } = r {
                let now: Vec<u8> = p.own.iter().map(|&i| (cloth.wet[i] * 255.0) as u8).collect();
                wet.push(Some(now).filter(|w| w.iter().any(|&w| w > 0)));
            }
        }
        if f + 1 == count {
            break;
        }
        // Whatever reached its time is free from here on.
        for i in (0..followers.len()).rev() {
            if let Some((when, _)) = followers[i].lets_go.filter(|l| l.0 <= f) {
                let gone = followers.swap_remove(i);
                debug_assert!(when <= f);
                let b = &mut world.bodies[gone.handle];
                let (v, w) = (b.linvel(), b.angvel());
                b.set_body_type(RigidBodyType::Dynamic, true);
                b.set_linvel(v, true);
                b.set_angvel(w, true);
                release(&mut world, gone.handle, &of(&gone.id));
            }
        }
        for p in parts.iter().filter(|p| p.first == f) {
            let (held, v) = if p.cloth { (&mut cloth.held, &mut cloth.v) } else { (&mut fluid.held, &mut fluid.v) };
            for &i in &p.own {
                held[i] = false;
                v[i] += p.velocity;
            }
            p.pins.iter().for_each(|&i| held[i] = true);
        }

        for &(_, id, reach, power) in blasts.iter().filter(|b| b.0 == f) {
            let at = to(ev.pass(&player.doc)?.world(id)?.translation);
            // shortcut: nothing gives shelter from it; ask the walls for a way through if that is missed.
            let push = |x: V| {
                let l = x.distance(at);
                ((x - at) / l.max(1e-3) + V::Z * 0.4).normalize_or_zero() * (9.0 * reach.sqrt() * power * (1.0 - l / reach).max(0.0))
            };
            let now = |world: &PhysicsWorld| world.rigid_bodies().map(|(h, b)| (h, State::of(b))).collect::<HashMap<_, _>>();
            let room = |world: &PhysicsWorld, h: RigidBodyHandle| world.bodies[h].colliders().iter().map(|&c| world.colliders[c].compute_aabb()).reduce(|a, b| a.merged(&b));
            let state = now(&world);
            for b in &brittle {
                let near = bodies[b.body].0.and_then(|h| room(&world, h)).map(|r| at.clamp(r.mins, r.maxs));
                if let Some(at) = near.filter(|&x| push(x).length() >= b.limit) {
                    let hit = Hit { at, speed: push(at).length(), other: None };
                    lifts.extend(burst(&pass, &mut world, &mut walls, &mut bodies, &mut broken, b, &of(&b.id), &hit, &state, f + 1, share, grains)?);
                }
            }
            for h in now(&world).into_keys().filter(|&h| world.bodies[h].is_dynamic()).collect::<Vec<_>>() {
                let Some(size) = room(&world, h).map(|r| r.extents()) else { continue };
                let b = &mut world.bodies[h];
                // Light and wide things fly farther.
                let v = push(b.center_of_mass()) * (60.0 * size.element_product().powf(2.0 / 3.0) / b.mass()).clamp(0.1, 2.0);
                b.set_linvel(b.linvel() + v, true);
                b.set_angvel(b.angvel() + V::Z.cross(v) / size.max_element(), true);
            }
            for (v, x) in cloth.v.iter_mut().zip(&cloth.x).chain(fluid.v.iter_mut().zip(&fluid.x)) {
                *v += push(*x);
            }
        }
        followers.retain(|w| world.bodies.contains(w.handle));

        // Where the taps are at the start and at the end of the frame.
        let taps = |doc: &Document| -> Result<Vec<Option<DAffine3>>> {
            let running = |p: &Part| p.tap.as_ref().is_some_and(|t| (p.first..t.until).contains(&f));
            if !parts.iter().any(running) {
                return Ok(vec![None; parts.len()]);
            }
            let now = ev.pass(doc)?;
            parts.iter().map(|p| running(p).then(|| now.world(&p.id)).transpose()).collect()
        };
        let open = taps(&player.doc)?;
        if timed {
            player.go(ev, (f + 1) as f64 / fps)?;
        }
        let shut = taps(&player.doc)?;
        if f % (fps / 3.0).ceil() as usize == 0 {
            fluid.settle(&walls);
        }
        let e = &player.doc.environment;
        let (gravity, wind) = (V::new(0.0, 0.0, -e.gravity as f32), V::from_array(e.wind.map(|x| x as f32)));
        world.gravity = gravity;
        let mut goals: Vec<(usize, bool, V)> = vec![];
        if timed {
            let now = ev.pass(&player.doc)?;
            for w in &mut followers {
                w.was = w.now;
                w.now = pose(w.rest, w.matrix(&now)?);
            }
            for p in &parts {
                let waits = p.first > f;
                if (waits || !p.pins.is_empty()) && !p.own.is_empty() {
                    let m = now.world(&p.id)?;
                    let place = |i: usize| (i, p.cloth, to(m.transform_point3(p.local[i - p.own[0]])));
                    if waits { goals.extend(p.own.iter().copied().map(place)) } else { goals.extend(p.pins.iter().copied().map(place)) }
                }
            }
        }
        let from: Vec<V> = goals.iter().map(|g| if g.1 { cloth.x[g.0] } else { fluid.x[g.0] }).collect();

        // Cloth is firm only in small steps; the others do with ordinary ones.
        let mut steps = (if cloth.x.is_empty() { 60.0 } else { 120.0 } * frame).ceil();
        if !fluid.x.is_empty() {
            fluid.expect(&walls, last, frame);
            steps = steps.max((frame / fluid.longest(gravity.length() * frame * 0.2)).ceil().min((600.0 * frame).ceil()));
        }
        let dt = frame / steps;
        last = dt;
        world.integration_parameters.dt = dt;
        for s in 0..steps as usize {
            let k = (s + 1) as f32 / steps;
            for w in &followers {
                world.bodies[w.handle].set_next_kinematic_position(between(&w.was, &w.now, k));
            }
            let whole: Vec<(&Brittle, RigidBodyHandle)> = brittle.iter().filter_map(|b| Some((b, bodies[b.body].0?))).collect();
            if !whole.is_empty() {
                before.clear();
                before.extend(world.rigid_bodies().map(|(h, b)| (h, State::of(b))));
            }
            world.step();
            let hits: Vec<(&Brittle, Hit)> = whole.into_iter().filter_map(|(b, h)| Some((b, hit(&world, h, &before).filter(|h| h.speed >= b.limit)?))).collect();
            for (b, hit) in &hits {
                lifts.extend(burst(&pass, &mut world, &mut walls, &mut bodies, &mut broken, b, &of(&b.id), hit, &before, f + 1, share, grains)?);
            }
            if !hits.is_empty() {
                followers.retain(|w| world.bodies.contains(w.handle));
            }
            if !grains {
                continue;
            }
            for w in &followers {
                for wall in &mut walls.all[w.walls.clone()] {
                    (wall.was, wall.now) = (wall.now, between(&w.was, &w.now, k));
                }
            }
            for w in &mut walls.all {
                if let Some(b) = w.body.map(|b| &world.bodies[b]).filter(|b| b.is_dynamic()) {
                    (w.was, w.now) = (w.now, *b.position());
                }
            }
            if wet {
                cloth.was.clone_from(&cloth.x);
                for (p, (a, b)) in parts.iter_mut().zip(open.iter().zip(&shut)) {
                    if let (Some(tap), Some(a), Some(b)) = (&mut p.tap, a, b) {
                        let (a, b) = (a.to_cols_array(), b.to_cols_array());
                        let now = DAffine3::from_cols_array(&std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k as f64));
                        tap.run(&mut fluid, &mut p.own, now, p.velocity, dt);
                    }
                }
                lifts.retain(|l| world.bodies.contains(l.0));
            }
            for (g, a) in goals.iter().zip(&from) {
                let (x, v) = if g.1 { (&mut cloth.x, &mut cloth.v) } else { (&mut fluid.x, &mut fluid.v) };
                x[g.0] = a.lerp(g.2, k);
                v[g.0] = (g.2 - a) / frame;
            }
            let time = (f as f32 + k) * frame;
            walls.tick += 1;
            let mut far = 0f32;
            for w in &mut walls.all {
                if w.was != w.now {
                    w.moved = walls.tick;
                    far = far.max(w.travel());
                }
            }
            walls.way += far as f64;
            let mut given = cloth.step(&walls, dt, gravity, wind, time);
            let mut wet = fluid.step(&walls, &mut cloth, dt, gravity);
            // Two masses that meet share the push. If all of it went to the body, a light one would swing up without end.
            let mut met: HashMap<RigidBodyHandle, f32> = HashMap::new();
            wet.iter().for_each(|w| *met.entry(w.0).or_default() += fluid.mass[0]);
            for (body, impulse, _) in &mut wet {
                let own = world.bodies[*body].mass();
                *impulse *= own / (own + met[body]);
            }
            for (handle, lift) in &mut lifts {
                let Some(room) = world.bodies[*handle].colliders().iter().map(|&c| world.colliders[c].compute_aabb()).reduce(|a, b| a.merged(&b)) else { continue };
                float(&mut world.bodies[*handle], lift, &wet, *handle, &fluid, room, -gravity.z, dt);
            }
            given.extend(wet);
            for (body, impulse, at) in given {
                let b = &mut world.bodies[body];
                if b.is_dynamic() {
                    b.apply_impulse_at_point(impulse, at, true);
                }
            }
        }
        if cloth.x.iter().chain(&fluid.x).any(|x| !x.is_finite()) {
            bail!("the simulation got out of control at {:.2} s; use fewer extreme values", f as f64 / fps);
        }
    }
    let shapes = parts.into_iter().map(|p| p.id).zip(results).chain(broken).collect();
    Ok(Sim { key, fps, solids, bodies: bodies.into_iter().map(|b| b.1).collect(), shapes })
}

/// Replaces a body by its shards, which go on from where it was in the step before the hit. `first`: the frame they show up in.
#[allow(clippy::too_many_arguments)]
fn burst(
    pass: &Pass, world: &mut PhysicsWorld, walls: &mut Walls, bodies: &mut Vec<(Option<RigidBodyHandle>, Fall)>, broken: &mut HashMap<String, Shape>,
    b: &Brittle, p: &Physics, hit: &Hit, before: &HashMap<RigidBodyHandle, State>, first: usize, most: usize, grains: bool,
) -> Result<Vec<(RigidBodyHandle, Lift)>> {
    let Some(handle) = bodies[b.body].0.take() else { return Ok(vec![]) };
    let own = before[&handle];
    let mass = world.bodies[handle].mass();
    let (mut members, mut closed) = (vec![], vec![]);
    for id in &b.members {
        let found = pass.object(id)?;
        let mut m = (*found.1).clone();
        m.transform(&pass.world(id)?);
        members.push(m);
        closed.push(pass.closed(&found));
    }
    let shards = shatter::shatter(&members, &closed, back(own.pose.inverse_transform_point(hit.at)).as_dvec3(), ((20.0 * p.detail) as usize).clamp(4, most), most);
    world.remove_body(handle);
    // Out of the way of everything, but known to all who touched them.
    for w in &mut walls.all[b.walls.clone()] {
        let away = Pose::translation(0.0, 0.0, 1e9);
        (w.body, w.was, w.now, w.moved) = (None, away, away, walls.tick + 1);
    }
    walls.way += 1e3;
    // What hit it goes on with all but the speed that breaking took.
    let mut push = -own.at(hit.at);
    if let Some((h, was)) = hit.other.and_then(|h| Some((h, before.get(&h)?))) {
        push += was.at(hit.at);
        let o = &mut world.bodies[h];
        if o.is_dynamic() {
            push *= o.mass() / (o.mass() + mass);
            let kept = 1.0 - b.limit / hit.speed;
            o.set_linvel(o.linvel().lerp(was.v, kept), true);
            o.set_angvel(o.angvel().lerp(was.w, kept), true);
        }
    }
    let mut whole: Vec<(Mesh, Vec<crate::rig::Weight>)> = b.members.iter().map(|_| Default::default()).collect();
    let (mut handles, mut lifts) = (vec![], vec![]);
    let (lo, hi) = members.iter().filter_map(Mesh::bounds).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or_default();
    let size = (hi - lo).length() as f32;
    for (k, shard) in shards.into_iter().enumerate() {
        let mut soup = Soup { pos: vec![], tris: vec![], closed: shard.iter().all(|s| closed[s.0]), volume: 0.0 };
        for (i, m) in &shard {
            let part = Soup::new(m, DAffine3::IDENTITY, true);
            soup.append(&part);
            soup.volume += part.volume;
            let (mesh, skin) = &mut whole[*i];
            mesh.append(m);
            skin.resize(mesh.pos.len(), [[k as u8, 0, 0, 0], [255, 0, 0, 0]]);
        }
        let (lo, hi) = soup.pos.iter().fold((soup.pos[0], soup.pos[0]), |(a, b), &x| (a.min(x), b.max(x)));
        let (middle, wide) = ((lo + hi) / 2.0, (hi - lo).length());
        let c = own.pose * middle;
        let far = c.distance(hit.at) / size;
        let any = |n: usize| ((k * 7 + n) as f32 * 0.618_034).fract();
        let out = (c - hit.at).normalize_or_zero() * hit.speed * 0.35 * (-far * 2.0).exp() * (0.5 + any(1));
        let spin = (V::new(any(2), any(3), any(4)) - 0.5) * (hit.speed / wide.max(0.01) * (-far * 2.0).exp()).min(30.0);
        let body = world.insert_body(RigidBodyBuilder::dynamic().pose(own.pose).linvel(own.at(c) + push * (-far * 4.0).exp() + out).angvel(own.w + spin)
            .ccd_enabled(true).linear_damping(0.02).angular_damping(0.6));
        // A little smaller than they look, so that neighbours do not start inside each other.
        let mut small = Soup { pos: soup.pos.clone(), tris: vec![], ..soup };
        small.pos.iter_mut().for_each(|x| *x = middle + (*x - middle) * (1.0 - (0.001 / wide).min(0.03)));
        let shape = small.hull().map_or_else(|| { let h = (hi - lo) / 2.0; ColliderBuilder::cuboid(h.x, h.y, h.z).translation(middle) }, ColliderBuilder::new);
        let c = shape.friction(p.friction as f32).restitution(p.bounce as f32 * 0.7).restitution_combine_rule(CoefficientCombineRule::Max)
            .mass(soup.volume.max(1e-9) * p.density as f32 * 1000.0);
        world.colliders.insert_with_parent(c, body, &mut world.bodies);
        handles.push(bodies.len());
        // Heavy ones lie on the bottom anyway, and there are many.
        if p.density < 1.0 {
            lifts.push((body, Lift { volume: soup.volume, got: 0.0 }));
        }
        bodies.push((Some(body), Fall { first, path: vec![] }));
        if grains {
            walls.all.push(Wall { mesh: soup.mesh()?, closed: soup.closed, friction: p.friction as f32, body: Some(body), was: own.pose, now: own.pose, moved: walls.tick + 1 });
        }
    }
    for (id, (mut mesh, skin)) in b.members.iter().zip(whole) {
        let rest = pass.world(id)?;
        mesh.transform(&rest.inverse());
        broken.insert(id.clone(), Shape::Broken { first, mesh: Arc::new(mesh), skin: Arc::new(skin), bodies: handles.clone(), rest });
    }
    Ok(lifts)
}

/// How much a liquid carries a body.
struct Lift {
    volume: f32,
    /// Upward force that the particles gave lately.
    got: f32,
}

/// Particles do not fit under a thing that lies flat on the ground, but water does get there: what they fail to lift is added.
#[allow(clippy::too_many_arguments)]
fn float(b: &mut RigidBody, lift: &mut Lift, wet: &[particles::Push], own: RigidBodyHandle, fluid: &Fluid, room: Aabb, gravity: f32, dt: f32) {
    let touch = wet.iter().filter(|w| w.0 == own);
    let up: f32 = touch.clone().map(|w| w.1.z).sum();
    lift.got += (up / dt - lift.got) * (dt * 12.0).min(1.0);
    if !b.is_dynamic() || touch.count() < 8 {
        return;
    }
    // How high the water stands beside it. What clings to the body, splashes over it or is in it, as in a cup, says nothing.
    let around = lift.volume.cbrt() + fluid.gap * 2.0;
    let beside = |p: &V| {
        let far = ((room.mins - *p).max(*p - room.maxs)).truncate().max_element();
        (fluid.gap * 0.5..around).contains(&far)
    };
    let mut at: Vec<f32> = fluid.x.iter().filter(|p| beside(p)).map(|p| p.z).collect();
    if at.len() < 12 {
        return;
    }
    let k = at.len() * 9 / 10;
    let level = *at.select_nth_unstable_by(k, f32::total_cmp).1 + fluid.gap * 0.5;
    let share = ((level - room.mins.z) / room.extents().z).clamp(0.0, 1.0);
    let missing = fluid.mass[0] / fluid.gap.powi(3) * lift.volume * share * gravity - lift.got;
    // Rising and rolling in water is slow; without this a float would bob for ever.
    let slow = (share * dt * 14.0).min(0.5);
    b.apply_impulse(V::Z * (missing.max(0.0) * dt - b.linvel().z * b.mass() * slow), true);
    b.set_angvel(b.angvel() * (1.0 - slow * 0.5), true);
}

/// Speed that somebody gave it.
fn release(world: &mut PhysicsWorld, handle: RigidBodyHandle, p: &Physics) {
    let b = &mut world.bodies[handle];
    let (v, w) = (V::from_array(p.velocity.map(|x| x as f32)), V::from_array(p.spin.map(|x| x.to_radians() as f32)));
    b.set_linvel(b.linvel() + v, true);
    b.set_angvel(b.angvel() + w, true);
}
