//! Simple physics: solids that fall and pile up, cloth and liquids. A whole run is computed once from the document and
//! kept; a moment of it is looked up like a moment of any other animation. The document itself never changes.
mod particles;
mod surface;

use crate::anim::{self, Player};
use crate::doc::{Document, Kind};
use crate::eval::{Evaluator, Pass};
use crate::geom;
use crate::mesh::{Attr, Mesh};
use crate::op::{Op, V3};
use crate::select::Select;
use anyhow::{Context, Result, bail};
use glam::{DAffine3, DMat3, DQuat, DVec3, Vec3};
use particles::{Cloth, Fluid, Link, Wall, Walls};
use rapier3d::parry::shape::{TriMesh, TriMeshFlags};
use rapier3d::prelude::{
    CoefficientCombineRule, ColliderBuilder, PhysicsWorld, Pose, RigidBodyBuilder, RigidBodyHandle, RigidBodyType, Rotation, SharedShape, Vector as V,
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
    /// Cloth: 0 silk, 0.3 cotton, 1 leather.
    pub stiffness: f64,
    /// Cloth: what is held: top, bottom, left, right, front, back, corners, or a select such as {"tag":"collar"}. It follows the keys of the object.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<Pin>,
    /// Liquid: 0 water, 0.2 oil, 0.6 honey, 1 paste.
    pub viscosity: f64,
    /// Cloth and liquid: 1 normal, 0.5 quick, 2 fine.
    pub detail: f64,
}

impl Default for Physics {
    fn default() -> Self {
        Self {
            body: Body::Fixed, start: 0.0, density: 0.6, bounce: 0.2, friction: 0.5, velocity: [0.0; 3], spin: [0.0; 3], stiffness: 0.3, pin: None,
            viscosity: 0.0, detail: 1.0,
        }
    }
}

impl Physics {
    /// Whether it does anything on the timeline.
    pub fn acts(&self) -> bool {
        matches!(self.body, Body::Solid | Body::Cloth | Body::Liquid)
    }

    fn numbers(&self) -> Result<()> {
        let limits = [("bounce", self.bounce, 0.0, 1.0), ("friction", self.friction, 0.0, 1.0), ("stiffness", self.stiffness, 0.0, 1.0), ("viscosity", self.viscosity, 0.0, 1.0),
            ("detail", self.detail, 0.1, 4.0), ("density", self.density, 0.01, 30.0), ("start", self.start, 0.0, 3600.0)];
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
            (Body::Solid, Kind::Group) => {
                let mesh = |k: &String| matches!(pass.doc.objects[k].kind, Kind::Mesh { .. });
                if !pass.doc.subtree(id).iter().any(mesh) {
                    bail!("there is nothing in the group '{id}' that could fall");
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

enum Shape {
    Cloth { mesh: Mesh, frames: Vec<Vec<Vec3>> },
    Liquid { attr: Arc<Attr>, gap: f32, frames: Vec<Vec<Vec3>> },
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
        let b = &self.sim.bodies[*body];
        let x = self.t * self.sim.fps - b.first as f64;
        if x < -1e-6 {
            return None;
        }
        let i = ((x + 1e-6) as usize).min(b.path.len() - 1);
        let (p, q) = (&b.path[i], &b.path[(i + 1).min(b.path.len() - 1)]);
        let k = (x - i as f64).clamp(0.0, 1.0);
        Some(DAffine3::from_rotation_translation(p.0.slerp(q.0, k), p.1.lerp(q.1, k)) * *rest)
    }

    /// Geometry of cloth or a liquid now, in the space `world` of its object, and its key.
    pub fn shape(&self, ev: &Evaluator, id: &str, world: impl FnOnce() -> Result<DAffine3>) -> Option<Result<(u64, Arc<Mesh>)>> {
        let s = self.sim.shapes.get(id)?;
        let make = || {
            let m = world()?.inverse();
            let (Shape::Cloth { frames, .. } | Shape::Liquid { frames, .. }) = s;
            let i = ((self.t * self.sim.fps).round() as usize).min(frames.len() - 1);
            let mut h = DefaultHasher::new();
            ("moment", self.sim.key, id, i, m.to_cols_array().map(f64::to_bits)).hash(&mut h);
            let key = h.finish();
            let mesh = ev.cached(key, || {
                let mut out = match s {
                    Shape::Cloth { mesh, .. } => {
                        let bent = Mesh { pos: frames[i].iter().map(|p| p.as_dvec3()).collect(), faces: mesh.faces.clone(), clean: false };
                        // Rounded for the eye; the physics needs fewer points.
                        if bent.pos.len() > 12_000 { bent } else { geom::run(&Op::Subdivide { levels: 1, smooth: true, crease: None }, "", &[Arc::new(bent)])? }
                    }
                    Shape::Liquid { attr, gap, .. } => surface::surface(&frames[i], *gap, attr)?,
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
        self.sim.shapes.contains_key(id) || self.place(id).is_some()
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
        if matches!(o.kind, Kind::Mesh { .. } | Kind::Group) || held(id) {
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
        SharedShape::convex_hull(&(0..100).map(far).collect::<Vec<_>>())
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
                SharedShape::convex_decomposition(&pos, &self.tris)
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
    range: std::ops::Range<usize>,
    local: Vec<DVec3>,
    first: usize,
    velocity: V,
    /// Particles that stay held after the start.
    pins: Vec<usize>,
    cloth: bool,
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
            if o.physics.as_ref().is_some_and(|p| p.body == Body::Solid) {
                root = Some(k);
            }
            at = o.parent.as_ref().and_then(|p| begin.objects.get_key_value(p));
        }
        if let Some(r) = root {
            owner.insert(id, r);
        }
    }

    let mut world = PhysicsWorld::new();
    let mut walls = Walls { all: vec![], floor: 0.0, tick: 0 };
    let mut followers: Vec<Follower> = vec![];
    let mut bodies: Vec<(RigidBodyHandle, Fall)> = vec![];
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
    let surface = |c: ColliderBuilder, p: &Physics| {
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
                world.insert_collider(surface(s.collider(false, DAffine3::IDENTITY, 0, &mut known)?, &p), None);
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
                    let c = surface(s.collider(false, DAffine3::IDENTITY, 0, &mut known)?, &p);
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
        for id in members {
            if !matches!(begin.objects[id].kind, Kind::Mesh { .. }) || pass.object(id)?.1.faces.is_empty() {
                continue;
            }
            // Parts attached to others would follow boxes that grow when they turn; here they are simply stuck.
            if *id == *root || begin.objects[id].attach.is_some() {
                solids.insert(id.clone(), (bodies.len(), pass.world(id)?));
            }
            let s = soup(id)?;
            world.colliders.insert_with_parent(surface(s.collider(true, pass.world(id)?, pass.object(id)?.0, &mut known)?, &p), handle, &mut world.bodies);
            walls.all.push(Wall { mesh: s.mesh()?, closed: s.closed, friction: p.friction as f32, body: Some(handle), was: Pose::IDENTITY, now: Pose::IDENTITY, moved: 0 });
        }
        solids.insert(root.clone(), (bodies.len(), rest));
        let first = first(&p);
        if first > 0 {
            world.bodies[handle].set_body_type(RigidBodyType::KinematicPositionBased, false);
            followers.push(Follower { id: root.clone(), bone: None, rest, handle, was: Pose::IDENTITY, now: Pose::IDENTITY, walls: at..walls.all.len(), lets_go: Some((first, bodies.len())) });
        } else {
            release(&mut world, handle, &p);
        }
        bodies.push((handle, Fall { first, path: vec![] }));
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
    if !sheets.is_empty() || !pools.is_empty() {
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
        cloth.skin.resize(at + n, (mean * 0.3).max(1e-4));
        cloth.rest.extend(&x);
        cloth.x.extend(x);
        parts.push(Part { id: id.clone(), range: at..at + n, local: mesh.pos.clone(), first: first(&p), velocity: V::from_array(p.velocity.map(|v| v as f32)), pins, cloth: true });
        results.push(Shape::Cloth { mesh, frames: vec![] });
    }
    if !pools.is_empty() {
        let mut volume = 0.0;
        let mut detail: f64 = 0.0;
        for (id, p) in &pools {
            volume += (pass.object(id)?.1.volume() * pass.world(id)?.matrix3.determinant()).abs();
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
        fluid.mass.resize(at + n, (gap.powi(3) * p.density.max(1.0) * 1000.0) as f32);
        let back = m.inverse();
        parts.push(Part { id: id.clone(), range: at..at + n, local: world_points.into_iter().map(|q| back.transform_point3(q)).collect(), first: first(&p), velocity: V::from_array(p.velocity.map(|v| v as f32)), pins: vec![], cloth: false });
        results.push(Shape::Liquid { attr, gap: fluid.gap, frames: vec![] });
    }
    drop(pass);

    let mut lifts: Vec<(RigidBodyHandle, Lift)> = vec![];
    if !fluid.x.is_empty() {
        for (id, (body, _)) in solids.iter().filter(|(id, _)| of(id).body == Body::Solid) {
            let handle = bodies[*body].0;
            lifts.push((handle, Lift { volume: world.bodies[handle].mass() / (of(id).density as f32 * 1000.0), got: 0.0 }));
        }
        lifts.sort_by_key(|l| l.0.into_raw_parts());
    }

    let timed = !doc.timeline.tracks.is_empty() || followers.iter().any(|f| f.lets_go.is_none());
    let grains = !parts.is_empty();
    let frame = 1.0 / fps as f32;
    let mut last = frame;
    for f in 0..count {
        for (handle, fall) in &mut bodies {
            if f >= fall.first {
                let p = world.bodies[*handle].position();
                let (q, t) = (p.rotation.to_array().map(|x| x as f64), back(p.translation).as_dvec3());
                fall.path.push((DQuat::from_array(q).normalize(), t));
            }
        }
        for (p, r) in parts.iter().zip(&mut results) {
            let (Shape::Cloth { frames, .. } | Shape::Liquid { frames, .. }) = r;
            frames.push(if p.cloth { &cloth.x } else { &fluid.x }[p.range.clone()].iter().map(|&x| back(x)).collect());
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
            for i in p.range.clone() {
                held[i] = false;
                v[i] += p.velocity;
            }
            p.pins.iter().for_each(|&i| held[i] = true);
        }

        if timed {
            player.go(ev, (f + 1) as f64 / fps)?;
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
                if waits || !p.pins.is_empty() {
                    let m = now.world(&p.id)?;
                    let place = |i: usize| (i, p.cloth, to(m.transform_point3(p.local[i - p.range.start])));
                    if waits { goals.extend(p.range.clone().map(place)) } else { goals.extend(p.pins.iter().copied().map(place)) }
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
            world.step();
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
            for (g, a) in goals.iter().zip(&from) {
                let (x, v) = if g.1 { (&mut cloth.x, &mut cloth.v) } else { (&mut fluid.x, &mut fluid.v) };
                x[g.0] = a.lerp(g.2, k);
                v[g.0] = (g.2 - a) / frame;
            }
            let time = (f as f32 + k) * frame;
            walls.tick += 1;
            for w in &mut walls.all {
                if w.was != w.now {
                    w.moved = walls.tick;
                }
            }
            let mut wet = fluid.step(&walls, dt, gravity);
            // Two masses that meet share the push. If all of it went to the body, a light one would swing up without end.
            let mut met: HashMap<RigidBodyHandle, f32> = HashMap::new();
            wet.iter().for_each(|w| *met.entry(w.0).or_default() += fluid.mass[0]);
            for (body, impulse, _) in &mut wet {
                let own = world.bodies[*body].mass();
                *impulse *= own / (own + met[body]);
            }
            for (handle, lift) in &mut lifts {
                float(&mut world.bodies[*handle], lift, &wet, *handle, &fluid, -gravity.z, dt);
            }
            for (body, impulse, at) in cloth.step(&walls, dt, gravity, wind, time).into_iter().chain(wet) {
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
    let shapes = parts.into_iter().map(|p| p.id).zip(results).collect();
    Ok(Sim { key, fps, solids, bodies: bodies.into_iter().map(|b| b.1).collect(), shapes })
}

/// How much a liquid carries a body.
struct Lift {
    volume: f32,
    /// Upward force that the particles gave lately.
    got: f32,
}

/// Particles do not fit under a thing that lies flat on the ground, but water does get there: what they fail to lift is added.
fn float(b: &mut rapier3d::prelude::RigidBody, lift: &mut Lift, wet: &[particles::Push], own: RigidBodyHandle, fluid: &Fluid, gravity: f32, dt: f32) {
    let touch = wet.iter().filter(|w| w.0 == own);
    let up: f32 = touch.clone().map(|w| w.1.z).sum();
    lift.got += (up / dt - lift.got) * (dt * 12.0).min(1.0);
    if !b.is_dynamic() || touch.count() < 8 {
        return;
    }
    // How high the water stands beside it. What clings to the body or splashes over it says nothing.
    let (c, size) = (b.center_of_mass(), lift.volume.cbrt());
    let beside = |p: &V| (size * 0.8..size * 2.0 + fluid.gap * 2.0).contains(&(*p - c).truncate().length());
    let mut at: Vec<f32> = fluid.x.iter().filter(|p| beside(p)).map(|p| p.z).collect();
    if at.len() < 12 {
        return;
    }
    let k = at.len() * 9 / 10;
    let level = *at.select_nth_unstable_by(k, f32::total_cmp).1 + fluid.gap * 0.5;
    let share = ((level - (c.z - size * 0.5)) / size).clamp(0.0, 1.0);
    let missing = fluid.mass[0] / fluid.gap.powi(3) * lift.volume * share * gravity - lift.got;
    // Rising and rolling in water is slow; without this a float would bob for ever.
    let slow = (share * dt * 8.0).min(0.5);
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
