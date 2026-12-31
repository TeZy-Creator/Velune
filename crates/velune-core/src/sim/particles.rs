//! Cloth and liquids as particles that are moved first and corrected afterwards (position based dynamics): never
//! exact, always stable, and quick enough for an ordinary computer.
use rapier3d::parry::query::{PointQuery, Ray, RayCast};
use rapier3d::parry::shape::TriMesh;
use rapier3d::prelude::{Pose, RigidBodyHandle, Vector as V};
use rayon::prelude::*;
use smallvec::SmallVec;

/// Triangles that particles cannot pass, still or moving with a body.
pub struct Wall {
    pub mesh: TriMesh,
    /// A closed solid: whatever got inside is pushed out.
    pub closed: bool,
    pub friction: f32,
    /// The body that feels the particles.
    pub body: Option<RigidBodyHandle>,
    pub was: Pose,
    pub now: Pose,
    /// The last step in which it moved.
    pub moved: u32,
}

/// The surface near a particle, flattened, where it is at the end of the step.
#[derive(Clone, Copy)]
struct Plane {
    at: V,
    n: V,
    /// How far the surface moves in this step.
    drift: V,
    friction: f32,
    body: Option<RigidBodyHandle>,
    /// The wall it belongs to, with the place, its normal and the particle that asked in the space of that wall. The floor has none.
    wall: Option<u32>,
    local: [V; 3],
}

pub struct Walls {
    pub all: Vec<Wall>,
    /// Height below which nothing falls.
    pub floor: f32,
    /// Number of the current step.
    pub tick: u32,
    /// How far any of them can have moved since the beginning.
    pub way: f64,
}

/// What a particle gives to a body: impulse and place.
pub type Push = (RigidBodyHandle, V, V);
type Near = SmallVec<[Plane; 2]>;

impl Wall {
    /// How far any part of it moves in a step.
    pub fn travel(&self) -> f32 {
        if self.was == self.now {
            return 0.0;
        }
        self.mesh.local_aabb().vertices().iter().map(|&c| (self.was * c).distance(self.now * c)).fold(0.0, f32::max)
    }
}

impl Walls {
    /// Everything closer than `reach`. Which side a particle is on follows from where it was, so sheets without a volume work, too.
    fn near(&self, x: V, reach: f32) -> Near {
        let mut out = Near::new();
        if x.z - self.floor < reach {
            out.push(Plane { at: V::new(x.x, x.y, self.floor), n: V::Z, drift: V::ZERO, friction: 0.5, body: None, wall: None, local: [V::ZERO; 3] });
        }
        for (i, w) in self.all.iter().enumerate() {
            let p = w.was.inverse_transform_point(x);
            let b = w.mesh.local_aabb();
            if (p.cmplt(b.mins - reach) | p.cmpgt(b.maxs + reach)).any() {
                continue;
            }
            let Some(hit) = w.mesh.project_local_point_with_max_dist(p, false, reach) else { continue };
            let mut n = (p - hit.point).normalize_or_zero();
            if w.closed && hit.is_inside {
                n = -n;
            }
            if n != V::ZERO {
                let at = w.now * hit.point;
                let drift = at - w.was * hit.point;
                out.push(Plane { at, n: w.now.rotation * n, drift, friction: w.friction, body: w.body, wall: Some(i as u32), local: [hit.point, n, p] });
            }
        }
        out
    }

    /// What is in the way from `x` to `to`, as the walls see it, which move, too. Looking around only finds the nearest place of each wall, which is not enough for who moves fast.
    fn ahead(&self, x: V, to: V, room: f32, out: &mut Near) {
        for (i, w) in self.all.iter().enumerate() {
            let (p, q) = (w.was.inverse_transform_point(x), w.now.inverse_transform_point(to));
            let b = w.mesh.local_aabb();
            let len = p.distance(q);
            if len < room || (p.max(q).cmplt(b.mins - room) | p.min(q).cmpgt(b.maxs + room)).any() {
                continue;
            }
            let ray = Ray::new(p, (q - p) / len);
            let Some(hit) = w.mesh.cast_local_ray_and_get_normal(&ray, len + room, false) else { continue };
            let n = if hit.normal.dot(ray.dir) > 0.0 { -hit.normal } else { hit.normal };
            let on = p + ray.dir * hit.time_of_impact;
            let at = w.now * on;
            out.push(Plane { at, n: w.now.rotation * n, drift: at - w.was * on, friction: w.friction, body: w.body, wall: Some(i as u32), local: [on, n, p] });
        }
    }

    /// Where who wants to go from `x` to `to` gets, because nobody passes through a wall: planes only know its nearest place, and in a corner there are two.
    fn stop(&self, x: V, to: V) -> V {
        self.all.iter().fold(to, |to, w| {
            let (p, q) = (w.was.inverse_transform_point(x), w.now.inverse_transform_point(to));
            let b = w.mesh.local_aabb();
            if (p.max(q).cmplt(b.mins) | p.min(q).cmpgt(b.maxs)).any() {
                return to;
            }
            match w.mesh.cast_local_ray(&Ray::new(p, q - p), 1.0, false) {
                Some(t) => w.now * (p + (q - p) * t * 0.9),
                None => to,
            }
        })
    }

    /// Takes a plane along with its wall. False when the particle, now at `x`, has moved over the wall by more than `far`.
    fn follow(&self, p: &mut Plane, x: V, asked: V, far: f32) -> bool {
        let Some(i) = p.wall else { return x.distance(asked) <= far };
        let w = &self.all[i as usize];
        if w.moved == self.tick || p.drift != V::ZERO {
            (p.at, p.n) = (w.now * p.local[0], w.now.rotation * p.local[1]);
            p.drift = p.at - w.was * p.local[0];
        }
        w.was.inverse_transform_point(x).distance(p.local[2]) <= far
    }
}

/// Keeps `x` at least `r` away from the planes and slows it down along them: `grip` as dry things rub, `stick` as glue does.
/// What is inside a body already leaves by `calm` at most: pushed out at once it would shoot away, and the body, too.
#[allow(clippy::too_many_arguments)]
fn hold(planes: &[Plane], x: &mut V, from: V, r: f32, grip: f32, stick: f32, part: f32, calm: f32, mut push: impl FnMut(&Plane, V)) {
    for p in planes {
        let mut deep = r - (*x - p.at).dot(p.n);
        if p.body.is_some() && (from + p.drift * part - p.at).dot(p.n) < 0.0 {
            deep = deep.min(calm);
        }
        if deep > 0.0 {
            let old = *x;
            *x += p.n * deep;
            let slide = *x - from - p.drift * part;
            let along = slide - p.n * slide.dot(p.n);
            let most = deep * (p.friction + grip);
            let l = along.length();
            *x -= along * if l <= most { 1.0 } else { (most / l).max(stick) };
            push(p, *x - old);
        }
    }
}

/// Particles sorted by the cube of space they are in: neighbours in space are neighbours in memory.
struct Grid {
    size: f32,
    lo: V,
    /// Cubes along each axis, or none if they would be too many; then their numbers are scrambled into a table.
    n: Option<[i32; 3]>,
    start: Vec<u32>,
    /// Sorted: the index each particle had, and where it is.
    items: Vec<u32>,
    x: [Vec<f32>; 3],
}

impl Grid {
    fn slot(&self, c: [i32; 3]) -> usize {
        match self.n {
            Some(n) => (c[0] + n[0] * (c[1] + n[1] * c[2])) as usize,
            None => {
                let h = (c[0] as u32).wrapping_mul(73_856_093) ^ (c[1] as u32).wrapping_mul(19_349_663) ^ (c[2] as u32).wrapping_mul(83_492_791);
                h as usize & (self.start.len() - 2)
            }
        }
    }

    fn cell(&self, p: V) -> [i32; 3] {
        // One empty cube all around, so that looking at the neighbours needs no checks. Who is outside counts to the cube at the rim:
        // neighbours still find each other there.
        let most = self.n.map_or([i32::MAX; 3], |n| n.map(|n| n - 2));
        let c = (p - self.lo) / self.size;
        std::array::from_fn(|k| if self.n.is_some() { (c[k] as i32 + 1).clamp(1, most[k]) } else { c[k] as i32 + 1 })
    }

    fn new(x: &[V], size: f32) -> Grid {
        let (lo, hi) = x.iter().fold((x[0], x[0]), |(a, b), &p| (a.min(p), b.max(p)));
        // A few drops that flew far away must not make the grid huge.
        let mean = x.iter().sum::<V>() / x.len() as f32;
        let spread = x.iter().map(|p| (p - mean) * (p - mean)).sum::<V>() / x.len() as f32;
        let wide = V::new(spread.x.sqrt(), spread.y.sqrt(), spread.z.sqrt()) * 3.0;
        let (lo, hi) = (lo.max(mean - wide), hi.min(mean + wide));
        let n = ((hi - lo) / size).to_array().map(|w| w + 3.0);
        let n = (n[0] * n[1] * n[2] < x.len() as f32 * 60.0).then(|| n.map(|n| n as i32));
        let slots = n.map_or((x.len() * 2).next_power_of_two(), |n| n.iter().product::<i32>() as usize);
        let mut g = Grid { size, lo, n, start: vec![0; slots + 1], items: vec![0; x.len()], x: Default::default() };
        let at: Vec<usize> = x.iter().map(|&p| g.slot(g.cell(p))).collect();
        at.iter().for_each(|&s| g.start[s] += 1);
        let mut sum = 0;
        for s in &mut g.start {
            sum += *s;
            *s = sum;
        }
        for (i, &s) in at.iter().enumerate().rev() {
            g.start[s] -= 1;
            g.items[g.start[s] as usize] = i as u32;
        }
        g.x = [0, 1, 2].map(|k| g.items.iter().map(|&i| x[i as usize][k]).collect());
        g
    }

    fn at(&self, i: usize) -> V {
        V::new(self.x[0][i], self.x[1][i], self.x[2][i])
    }

    /// Particles closer to `p` than one cube, by their sorted place.
    #[inline(always)]
    fn around(&self, p: V, mut f: impl FnMut(usize)) {
        let c = self.cell(p);
        let mut look = |from: usize, to: usize| {
            let (from, to) = (self.start[from] as usize, self.start[to] as usize);
            let most = self.size * self.size;
            let [x, y, z] = [0, 1, 2].map(|k| &self.x[k][from..to]);
            let (xs, ys, zs) = (x.as_chunks::<8>(), y.as_chunks::<8>(), z.as_chunks::<8>());
            for (i, ((x, y), z)) in xs.0.iter().zip(ys.0).zip(zs.0).enumerate() {
                let mut near = 0u32;
                for k in 0..8 {
                    let far = (p.x - x[k]) * (p.x - x[k]) + (p.y - y[k]) * (p.y - y[k]) + (p.z - z[k]) * (p.z - z[k]);
                    near |= ((far < most) as u32) << k;
                }
                while near != 0 {
                    f(from + i * 8 + near.trailing_zeros() as usize);
                    near &= near - 1;
                }
            }
            for j in to - xs.1.len()..to {
                if p.distance_squared(self.at(j)) < most {
                    f(j);
                }
            }
        };
        if self.n.is_some() {
            for k in 0..9 {
                let s = self.slot([c[0] - 1, c[1] + k % 3 - 1, c[2] + k / 3 - 1]);
                look(s, s + 3);
            }
            return;
        }
        let mut done: SmallVec<[usize; 27]> = SmallVec::new();
        for k in 0..27 {
            let s = self.slot([c[0] + k % 3 - 1, c[1] + k / 3 % 3 - 1, c[2] + k / 9 - 1]);
            // Two cubes may share a slot.
            if !done.contains(&s) {
                done.push(s);
                look(s, s + 1);
            }
        }
    }
}

// ---- cloth ------------------------------------------------------------------------------------

/// Two particles that keep their distance.
#[derive(Clone, Copy)]
pub struct Link {
    pub a: u32,
    pub b: u32,
    pub len: f32,
    /// Share of the error that is corrected at once.
    pub firm: f32,
    /// Its middle must not go through things either: between two particles there is cloth, too.
    pub skin: bool,
}

/// All sheets together, so that they also touch each other.
#[derive(Default)]
pub struct Cloth {
    pub x: Vec<V>,
    pub v: Vec<V>,
    /// Where the particles were at rest: neighbours there may stay close.
    pub rest: Vec<V>,
    /// Held particles are moved by somebody else.
    pub held: Vec<bool>,
    pub links: Vec<Link>,
    pub tris: Vec<[u32; 3]>,
    pub grip: Vec<f32>,
    /// Distance kept from other things.
    pub skin: Vec<f32>,
    /// How much water it takes up: 0 leather, 1 silk. And how wet it is, up to 1.
    pub soak: Vec<f32>,
    pub wet: Vec<f32>,
    /// Where the particles were before the current step, and what liquids have pushed them with since.
    pub was: Vec<V>,
    load: Vec<V>,
    /// The same as a force, evened out: blow by blow it would make the cloth tremble.
    weight: Vec<V>,
    /// Triangles around each particle, one after another, and where those of each particle end.
    around: (Vec<u32>, Vec<u32>),
    /// The longest side of a triangle at rest.
    long: f32,
}

/// Kilograms per square metre.
const WEAVE: f32 = 0.3;
/// Small steps per second: they make cloth firm for less work than repeated corrections.
const INNER: f32 = 600.0;
/// Share of the water lying on wet silk that gets through each second.
const SEEP: f32 = 0.5;

/// The point of a triangle nearest to `p`, as shares of its corners.
fn nearest(p: V, [a, b, c]: [V; 3]) -> [f32; 3] {
    let edge = |a: V, b: V| ((p - a).dot(b - a) / a.distance_squared(b).max(1e-20)).clamp(0.0, 1.0);
    let n = (b - a).cross(c - a);
    let all = n.length_squared().max(1e-30);
    let (u, v) = ((p - a).cross(c - a).dot(n) / all, (b - a).cross(p - a).dot(n) / all);
    if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
        return [1.0 - u - v, u, v];
    }
    let (x, y, z) = (edge(a, b), edge(b, c), edge(c, a));
    let sides = [[1.0 - x, x, 0.0], [0.0, 1.0 - y, y], [z, 0.0, 1.0 - z]];
    let far = |s: &[f32; 3]| (a * s[0] + b * s[1] + c * s[2]).distance_squared(p);
    sides.into_iter().min_by(|s, t| far(s).total_cmp(&far(t))).unwrap()
}

impl Cloth {
    /// Works out what follows from its parts once they are all there.
    pub fn finish(&mut self) {
        let n = self.x.len();
        self.wet = vec![0.0; n];
        self.load = vec![V::ZERO; n];
        self.weight = vec![V::ZERO; n];
        self.was = self.x.clone();
        let mut own = vec![vec![]; n];
        for (i, t) in self.tris.iter().enumerate() {
            t.iter().for_each(|&v| own[v as usize].push(i as u32));
            let [a, b, c] = t.map(|v| self.x[v as usize]);
            self.long = self.long.max(a.distance(b)).max(b.distance(c)).max(c.distance(a));
        }
        for list in own {
            self.around.0.extend(list);
            self.around.1.push(self.around.0.len() as u32);
        }
    }

    /// The cloth close to each of these places, which are where they were before the step; `need` says how close.
    fn near(&self, x: &[V], need: impl Fn(usize) -> f32 + Sync) -> Vec<Option<Sheet>> {
        let most = (0..x.len()).map(&need).fold(0.0, f32::max);
        let grid = Grid::new(&self.was, self.long * 0.6 + most);
        let (lo, hi) = self.was.iter().fold((V::MAX, V::MIN), |(a, b), &p| (a.min(p), b.max(p)));
        x.par_iter().enumerate().with_min_len(BLOCK).map(|(i, &p)| {
            let need = need(i);
            if (p + need).cmplt(lo).any() || (p - need).cmpgt(hi).any() {
                return None;
            }
            let (mut best, mut at) = (f32::MAX, None);
            grid.around(p, |j| {
                let d = grid.at(j).distance_squared(p);
                if d < best {
                    (best, at) = (d, Some(grid.items[j] as usize));
                }
            });
            if best.sqrt() > need + self.long * 0.7 {
                return None;
            }
            // The triangle nearest to a point is one of those around the nearest corner, unless the cloth is badly out of shape.
            let v = at?;
            let own = if v == 0 { 0 } else { self.around.1[v - 1] as usize }..self.around.1[v] as usize;
            let found = self.around.0[own].iter().map(|&t| {
                let t = self.tris[t as usize];
                let share = nearest(p, t.map(|v| self.was[v as usize]));
                let on = |x: &[V]| (0..3).map(|k| x[t[k] as usize] * share[k]).sum::<V>();
                (on(&self.was), on(&self.x), t, share)
            }).min_by(|a, b| a.0.distance_squared(p).total_cmp(&b.0.distance_squared(p)))?;
            let (was, now, tri, share) = found;
            let n = (p - was).normalize_or_zero();
            (n != V::ZERO && was.distance(p) < need).then(|| {
                Sheet { plane: Plane { at: now, n, drift: now - was, friction: self.grip[v], body: None, wall: None, local: [V::ZERO; 3] }, tri, share }
            })
        }).collect()
    }

    /// Wet spots grow, but a damp edge stays.
    fn spread(&mut self, dt: f32) {
        if self.wet.iter().all(|&w| w == 0.0) {
            return;
        }
        for l in self.links.iter().filter(|l| l.firm == 1.0) {
            let (a, b) = (l.a as usize, l.b as usize);
            let d = self.wet[a] - self.wet[b];
            let flow = d.signum() * (d.abs() - 0.1).max(0.0) * (dt * 4.0).min(0.2) * self.soak[a].min(self.soak[b]);
            self.wet[a] -= flow;
            self.wet[b] += flow;
        }
    }

    /// A liquid pushes a place of it, and makes it wet.
    fn lay(&mut self, s: &Sheet, impulse: V, dt: f32) {
        for (v, share) in s.tri.map(|v| v as usize).into_iter().zip(s.share) {
            self.load[v] += impulse * share;
            self.wet[v] = (self.wet[v] + share * self.soak[v] * dt * 6.0).min(1.0);
        }
    }

    /// Kilograms per square metre at a particle: wet cloth weighs three times as much.
    fn weave(&self, i: usize) -> f32 {
        WEAVE * (1.0 + 2.0 * self.wet[i])
    }

    pub fn step(&mut self, walls: &Walls, dt: f32, gravity: V, wind: V, time: f32) -> Vec<Push> {
        let n = self.x.len();
        if n == 0 {
            return vec![];
        }
        // Air: only what blows against the surface counts. Gusts wander over the cloth.
        let mut force = vec![V::ZERO; n];
        let mut area = vec![1e-9f32; n];
        for t in &self.tris {
            let [a, b, c] = t.map(|i| i as usize);
            let w = (self.x[b] - self.x[a]).cross(self.x[c] - self.x[a]) * 0.5;
            let size = w.length();
            let m = (self.x[a] + self.x[b] + self.x[c]) / 3.0;
            let gust = 1.0 + 0.35 * (time * 3.1 + m.x * 2.3 + m.z * 1.7).sin() + 0.25 * (time * 7.3 - m.y * 3.1 + m.z * 2.9).sin();
            let flow = wind * gust - (self.v[a] + self.v[b] + self.v[c]) / 3.0;
            let normal = w / size.max(1e-12);
            let f = normal * (flow.dot(normal) * (0.3 + 0.6 * flow.dot(normal).abs()) * size / 3.0);
            for i in [a, b, c] {
                force[i] += f;
                area[i] += size / 3.0;
            }
        }
        // What liquids lay on it since the last step. shortcut: beyond 15 times gravity it is ignored, because so light a cloth would stretch like
        // rubber; more small steps would carry more.
        for i in 0..n {
            let now = std::mem::take(&mut self.load[i]) / dt;
            self.weight[i] = self.weight[i].lerp(now, (dt * 30.0).min(1.0));
            force[i] += self.weight[i].clamp_length_max(area[i] * self.weave(i) * gravity.length() * 15.0);
        }
        self.spread(dt);
        let inner = (dt * INNER).round().clamp(1.0, 5.0);
        let h = dt / inner;
        let near: Vec<Near> = (0..n).into_par_iter().with_min_len(128)
            .map(|i| if self.held[i] { Near::new() } else { walls.near(self.x[i], self.skin[i] * 1.5 + (self.v[i].length() + gravity.length() * dt) * dt) }).collect();
        // Middles matter only where both ends are close to something.
        let middles: Vec<(Link, Near)> = self.links.par_iter().with_min_len(512)
            .filter(|l| l.skin && !near[l.a as usize].is_empty() && !near[l.b as usize].is_empty())
            .map(|l| (*l, walls.near((self.x[l.a as usize] + self.x[l.b as usize]) * 0.5, l.len))).filter(|m| !m.1.is_empty()).collect();
        let mut pushes = vec![];
        for _ in 0..inner as usize {
            let from = self.x.clone();
            for i in (0..n).filter(|&i| !self.held[i]) {
                // Light cloth in strong wind must not overshoot the speed of the air.
                let a = (force[i] / (area[i] * self.weave(i))).clamp_length_max(wind.length() * 60.0 + 200.0);
                self.v[i] += (gravity + a) * h;
                self.x[i] += self.v[i] * h;
            }
            for l in &self.links {
                let (a, b) = (l.a as usize, l.b as usize);
                let (wa, wb) = (!self.held[a] as u8 as f32, !self.held[b] as u8 as f32);
                let d = self.x[b] - self.x[a];
                let len = d.length();
                if wa + wb > 0.0 && len > 1e-9 {
                    let c = d * ((len - l.len) / len * l.firm / (wa + wb));
                    self.x[a] += c * wa;
                    self.x[b] -= c * wb;
                }
            }
            for (l, planes) in &middles {
                let (a, b) = (l.a as usize, l.b as usize);
                let old = (self.x[a] + self.x[b]) * 0.5;
                let mut x = old;
                hold(planes, &mut x, (from[a] + from[b]) * 0.5, self.skin[a], self.grip[a], 0.0, 1.0 / inner, f32::MAX, |_, _| {});
                self.x[a] += (x - old) * !self.held[a] as u8 as f32;
                self.x[b] += (x - old) * !self.held[b] as u8 as f32;
            }
            for i in (0..n).filter(|&i| !near[i].is_empty()) {
                let at = self.x[i];
                // Wet cloth clings.
                let grip = self.grip[i] + self.wet[i];
                hold(&near[i], &mut self.x[i], from[i], self.skin[i], grip, 0.0, 1.0 / inner, f32::MAX, |p, moved| {
                    if let Some(b) = p.body {
                        pushes.push((b, -moved * (area[i] * WEAVE * (1.0 + 2.0 * self.wet[i]) / h), at));
                    }
                });
            }
            for i in (0..n).filter(|&i| !self.held[i]) {
                self.v[i] = (self.x[i] - from[i]) / h * 0.9995;
            }
        }
        self.keep_apart(dt);
        pushes
    }

    /// Folds lie on each other instead of passing through.
    fn keep_apart(&mut self, dt: f32) {
        let size = self.skin.iter().copied().fold(0.0, f32::max) * 2.2;
        let grid = Grid::new(&self.x, size);
        let (x, rest, skin) = (&self.x, &self.rest, &self.skin);
        let moves: Vec<V> = (0..x.len()).into_par_iter().with_min_len(128).map(|i| {
            if self.held[i] {
                return V::ZERO;
            }
            let (mut sum, mut count) = (V::ZERO, 0.0);
            grid.around(x[i], |j| {
                let j = grid.items[j] as usize;
                let d = x[i] - x[j];
                let thick = (skin[i] + skin[j]) * 1.1;
                let len = d.length();
                if j != i && len < thick && len > 1e-9 && rest[i].distance_squared(rest[j]) > thick * thick {
                    sum += d * ((thick - len) / len * 0.5);
                    count += 1.0;
                }
            });
            if count > 0.0 { sum / count } else { V::ZERO }
        }).collect();
        for (i, m) in moves.into_iter().enumerate().filter(|m| m.1 != V::ZERO) {
            self.x[i] += m;
            // Touching cloth rubs, and does not bounce.
            self.v[i] = self.v[i] * 0.97 + (m / dt).clamp_length_max(0.5) * 0.2;
        }
    }
}

// ---- liquids ----------------------------------------------------------------------------------

/// The cloth close to a particle: its plane, the triangle and the shares of its corners.
#[derive(Clone, Copy)]
struct Sheet {
    plane: Plane,
    tri: [u32; 3],
    share: [f32; 3],
}

/// All liquids together: they push each other.
#[derive(Default)]
pub struct Fluid {
    pub x: Vec<V>,
    pub v: Vec<V>,
    pub held: Vec<bool>,
    /// 0 water, 1 paste.
    pub thick: Vec<f32>,
    /// Kilograms per particle.
    pub mass: Vec<f32>,
    /// Distance between particles at rest.
    pub gap: f32,
    pub walls: Vec<Seen>,
    /// Kept for their memory: who is around whom, and how much it counts.
    blocks: Vec<Block>,
    weights: Vec<(Vec<Lane>, [f32; 2])>,
    /// How fast they pass each other: the fastest, but at most half of that counts if only a few do so. A handful of drops must not
    /// make a whole pool take tiny steps.
    pub rub: f32,
    /// The fastest anybody near a wall moves.
    pub graze: f32,
    /// How close it is to lying still: 1 does, 0 is awake. Calm water comes to rest and costs nothing until something moves in it.
    pub rest: f32,
    /// Where everybody was a while ago, and how far they had come on average by then.
    mark: (Vec<V>, f32),
}

/// Eight neighbours at once: most of the time goes into roots and divisions, which processors do in fours or eights.
type Lane = [f32; 8];
type Group = [u32; 8];
/// Particles that are worked on together.
const BLOCK: usize = 256;

/// Neighbours of a block of particles, one after another, and where those of each particle end.
#[derive(Default)]
struct Block {
    of: Vec<Group>,
    ends: Vec<u32>,
}

impl Block {
    fn near(&self, i: usize) -> &[Group] {
        &self.of[if i == 0 { 0 } else { self.ends[i - 1] as usize }..self.ends[i] as usize]
    }

    fn each(&self) -> impl Iterator<Item = &[Group]> {
        let mut from = 0;
        self.ends.iter().map(move |&end| &self.of[std::mem::replace(&mut from, end as usize)..end as usize])
    }
}

/// Compiles a function a second time for processors that take eight numbers at once. Both give the same results to the last bit.
macro_rules! wide {
    ($(#[$doc:meta])* fn $name:ident($($a:ident: $t:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        #[allow(clippy::too_many_arguments)]
        fn $name($($a: $t),*) {
            #[inline(always)]
            #[allow(clippy::too_many_arguments)]
            fn plain($($a: $t),*) $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                #[allow(clippy::too_many_arguments)]
                fn eight($($a: $t),*) { plain($($a),*) }
                if is_x86_feature_detected!("avx2") {
                    // SAFETY: the processor was just asked.
                    return unsafe { eight($($a),*) };
                }
            }
            plain($($a),*)
        }
    };
}

/// Way from eight neighbours to `p` and how long it is.
#[inline(always)]
fn ways(p: V, x: &[V], js: &Group) -> ([Lane; 3], Lane) {
    let mut d = [[0f32; 8]; 3];
    for k in 0..8 {
        let q = x[js[k] as usize];
        (d[0][k], d[1][k], d[2][k]) = (p.x - q.x, p.y - q.y, p.z - q.z);
    }
    let mut len = [0f32; 8];
    for k in 0..8 {
        len[k] = (d[0][k] * d[0][k] + d[1][k] * d[1][k] + d[2][k] * d[2][k]).sqrt().max(1e-9);
    }
    (d, len)
}

#[inline(always)]
fn total(f: Lane) -> f32 {
    (f[0] + f[1] + f[2] + f[3]) + (f[4] + f[5] + f[6] + f[7])
}

wide! {
    /// Finds the neighbours of a block. Number `n` stands for nobody and fills up the groups.
    fn gather(first: usize, n: usize, grid: &Grid, block: &mut Block) {
        block.of.clear();
        block.ends.clear();
        for i in first..n.min(first + BLOCK) {
            let (mut group, mut k) = ([n as u32; 8], 0);
            grid.around(grid.at(i), |j| if j != i {
                group[k] = j as u32;
                k += 1;
                if k == 8 {
                    block.of.push(group);
                    (group, k) = ([n as u32; 8], 0);
                }
            });
            if k > 0 {
                block.of.push(group);
            }
            block.ends.push(block.of.len() as u32);
        }
    }
}

wide! {
    /// How much each particle has to give way.
    fn press(first: usize, block: &Block, x: &[V], h: f32, slope: f32, full: f32, pull: f32, out: &mut [f32]) {
        for (n, (groups, out)) in block.each().zip(out).enumerate() {
            let p = x[first + n];
            let (mut sum, mut all, mut own) = ([0f32; 8], [0f32; 8], [[0f32; 8]; 3]);
            for js in groups {
                let (d, len) = ways(p, x, js);
                for k in 0..8 {
                    let q = (1.0 - len[k] / h).max(0.0);
                    let g = slope * q * q;
                    sum[k] += q * q * q;
                    all[k] += g * g;
                    let g = g / len[k];
                    own[0][k] += d[0][k] * g;
                    own[1][k] += d[1][k] * g;
                    own[2][k] += d[2][k] * g;
                }
            }
            let (sum, all, own) = (1.0 + total(sum), total(all), V::from_array(own.map(total)));
            *out = (sum / full - 1.0).max(-pull) / (all + own.length_squared() + 0.02 * slope * slope);
        }
    }
}

wide! {
    fn moves(first: usize, block: &Block, x: &[V], press: &[f32], h: f32, slope: f32, out: &mut [V]) {
        for (n, (groups, out)) in block.each().zip(out).enumerate() {
            let (p, own) = (x[first + n], press[first + n]);
            let mut m = [[0f32; 8]; 3];
            for js in groups {
                let (d, len) = ways(p, x, js);
                let mut other = [0f32; 8];
                for k in 0..8 {
                    other[k] = press[js[k] as usize];
                }
                for k in 0..8 {
                    let q = (1.0 - len[k] / h).max(0.0);
                    let g = (own + other[k]) * slope * q * q / len[k];
                    m[0][k] += d[0][k] * g;
                    m[1][k] += d[1][k] * g;
                    m[2][k] += d[2][k] * g;
                }
            }
            *out = V::from_array(m.map(total)).clamp_length_max(h * 0.1);
        }
    }
}

wide! {
    /// How much each neighbour counts, and how fast they are passed: the fastest, and the sum of the squares.
    fn weigh(first: usize, block: &Block, x: &[V], v: &[V], share: &[f32], h: f32, weights: &mut Vec<Lane>, rub: &mut [f32; 2]) {
        weights.clear();
        *rub = [0.0; 2];
        for (n, groups) in block.each().enumerate() {
            let (i, from) = (first + n, weights.len());
            let (mut all, mut fast) = (0.0, 0f32);
            for js in groups {
                let (len, past) = (ways(x[i], x, js).1, ways(v[i], v, js).1);
                let mut w = [0f32; 8];
                for k in 0..8 {
                    w[k] = (1.0 - len[k] / h).max(0.0);
                }
                for k in 0..8 {
                    fast = fast.max(if w[k] > 0.0 { past[k] } else { 0.0 });
                }
                all += total(w);
                weights.push(w);
            }
            *rub = [rub[0].max(fast), rub[1] + fast * fast];
            let k = share[i] / all.max(1e-9);
            weights[from..].iter_mut().flatten().for_each(|w| *w *= k);
        }
    }
}

wide! {
    /// Everybody goes along with the neighbours.
    fn follow(first: usize, block: &Block, weights: &[Lane], v: &[V], out: &mut [V]) {
        let mut from = 0;
        for (n, (groups, out)) in block.each().zip(out).enumerate() {
            let (mut sum, mut all) = ([[0f32; 8]; 3], [0f32; 8]);
            for (js, ws) in groups.iter().zip(&weights[from..]) {
                let mut u = [[0f32; 8]; 3];
                for k in 0..8 {
                    let v = v[js[k] as usize];
                    (u[0][k], u[1][k], u[2][k]) = (v.x, v.y, v.z);
                }
                for k in 0..8 {
                    sum[0][k] += u[0][k] * ws[k];
                    sum[1][k] += u[1][k] * ws[k];
                    sum[2][k] += u[2][k] * ws[k];
                    all[k] += ws[k];
                }
            }
            from += groups.len();
            *out = v[first + n] * (1.0 - total(all)) + V::from_array(sum.map(total));
        }
    }
}

/// What a particle knows about the walls around it, because asking takes long.
#[derive(Default)]
pub struct Seen {
    near: Near,
    from: V,
    tick: u32,
    way: f64,
    /// Everything closer than this is known, besides walls that moved since.
    good: f32,
}

impl Fluid {
    /// How far particles feel each other.
    fn reach(&self) -> f32 {
        self.gap * 2.1
    }

    fn speed(&self) -> f32 {
        self.v.iter().map(|v| v.length_squared()).fold(0.0, f32::max).sqrt()
    }

    /// The longest step with which particles do not jump over each other. What falls together needs no care.
    pub fn longest(&self, fall: f32) -> f32 {
        let free = 0.45 * self.reach() / (self.rub.max(self.speed() * 0.35) + fall).max(1e-3);
        free.min(self.gap * 2.5 / self.graze.max(1e-3))
    }

    /// Makes room for walls that are about to go through the liquid: `dt` is the last step, `ahead` the time to look at.
    pub fn expect(&mut self, walls: &Walls, dt: f32, ahead: f32) {
        let (lo, hi) = self.x.iter().fold((V::MAX, V::MIN), |(a, b), &p| (a.min(p), b.max(p)));
        for w in &walls.all {
            let speed = w.travel() / dt;
            let corners = w.mesh.local_aabb().vertices().map(|c| w.now * c);
            let (a, b) = corners.iter().fold((V::MAX, V::MIN), |(a, b), &p| (a.min(p), b.max(p)));
            let room = speed * ahead + self.gap;
            if speed > self.graze && (a - room).cmple(hi).all() && (b + room).cmpge(lo).all() {
                self.graze = speed;
            }
        }
    }

    /// Whether something moves in it.
    fn stirred(&self, walls: &Walls) -> bool {
        let (lo, hi) = self.x.iter().fold((V::MAX, V::MIN), |(a, b), &p| (a.min(p), b.max(p)));
        // What only trembles because the liquid does is no reason.
        walls.all.iter().filter(|w| w.moved == walls.tick && w.travel() > self.gap * 0.02).any(|w| {
            let (a, b) = w.mesh.local_aabb().vertices().iter().map(|&c| w.now * c).fold((V::MAX, V::MIN), |(a, b), p| (a.min(p), b.max(p)));
            (a - self.gap).cmple(hi).all() && (b + self.gap).cmpge(lo).all()
        })
    }

    /// Asked now and then. Waves and streams die away; the trembling that is left when they are gone does not, so where the way that
    /// particles come stops getting shorter, nothing but that is left. What is thick has little of it, but goes on creeping.
    pub fn settle(&mut self, walls: &Walls) {
        let n = self.x.len();
        if n == 0 || self.rest > 0.0 {
            return;
        }
        let same = n == self.mark.0.len() && !self.held.contains(&true);
        let far = if same { (self.x.iter().zip(&self.mark.0).map(|(a, b)| a.distance_squared(*b)).sum::<f32>() / n as f32).sqrt() / self.gap } else { f32::MAX };
        let least = if self.thick.iter().any(|&t| t > 0.05) { 0.2 } else { 2.0 };
        if far < least && far > self.mark.1 * 0.8 && !self.stirred(walls) {
            self.rest = f32::MIN_POSITIVE;
        }
        self.mark = (self.x.clone(), far);
    }

    /// Weight of all particles around one in a full liquid.
    fn full(&self) -> f32 {
        let (h, d) = (self.reach(), self.gap);
        let near = -3..=3i32;
        let all = near.clone().flat_map(|i| near.clone().flat_map(move |j| (-3..=3i32).map(move |k| V::new(i as f32, j as f32, k as f32) * d)));
        all.map(|p| (1.0 - p.length() / h).max(0.0).powi(3)).sum()
    }

    pub fn step(&mut self, walls: &Walls, cloth: &mut Cloth, dt: f32, gravity: V) -> Vec<Push> {
        let n = self.x.len();
        if n == 0 {
            return vec![];
        }
        if self.rest > 0.0 && (!cloth.x.is_empty() || self.stirred(walls)) {
            (self.rest, self.mark.1) = (0.0, f32::MAX);
        }
        if self.rest > 0.0 {
            self.rest = (self.rest + dt * 2.0).min(1.0);
            if self.rest == 1.0 {
                return vec![];
            }
        }
        let (h, r, full) = (self.reach(), self.gap * 0.5, self.full());
        let from = self.x.clone();
        for i in (0..n).filter(|&i| !self.held[i]) {
            self.v[i] = (self.v[i] + gravity * dt).clamp_length_max(h * 2.5 / dt);
            self.x[i] += self.v[i] * dt;
        }
        self.walls.resize_with(n, Seen::default);
        let (x, held) = (&self.x, &self.held);
        // Walls that moved at some time, with the room they take up in this step.
        let movers: Vec<(u32, u32, V, V)> = walls.all.iter().enumerate().filter(|w| w.1.moved > 0).map(|(i, w)| {
            let corners = w.mesh.local_aabb().vertices();
            let (lo, hi) = corners.iter().flat_map(|&c| [w.was * c, w.now * c]).fold((V::MAX, V::MIN), |(a, b), p| (a.min(p), b.max(p)));
            (i as u32, w.moved, lo, hi)
        }).collect();
        self.walls.par_iter_mut().enumerate().with_min_len(128).for_each(|(i, seen)| {
            if held[i] {
                return;
            }
            let at = from[i];
            let need = r * 1.5 + at.distance(x[i]);
            // Known planes last while the particle hardly moves over them, and go along with their walls.
            let mut fresh = seen.good > 0.0 && at.distance(seen.from) + need <= seen.good;
            for p in &mut seen.near {
                fresh = fresh && walls.follow(p, at, seen.from, r * 0.15);
            }
            // A wall that came closer since then is not known yet.
            let near = (walls.way - seen.way) as f32 + at.distance(seen.from) + need <= seen.good;
            fresh = fresh && (near || !movers.iter().any(|&(w, moved, lo, hi)| {
                moved > seen.tick && (at - need).cmple(hi).all() && (at + need).cmpge(lo).all() && !seen.near.iter().any(|p| p.wall == Some(w))
            }));
            if !fresh {
                let good = need + self.gap;
                *seen = Seen { near: walls.near(at, good), from: at, tick: walls.tick, way: walls.way, good };
            }
            if at.distance(x[i]) > r * 2.0 {
                walls.ahead(at, x[i], r, &mut seen.near);
                // Good for this step only.
                seen.good = 0.0;
            }
        });

        // Cloth moves and bends all the time, so it is looked up in every step.
        let mut sheets = if cloth.x.is_empty() { vec![] } else {
            let sway = cloth.x.iter().zip(&cloth.was).map(|(a, b)| a.distance_squared(*b)).fold(0.0, f32::max).sqrt();
            cloth.near(&from, |i| if held[i] { 0.0 } else { r * 1.5 + from[i].distance(x[i]) + sway })
        };
        // Water seeps through wet cloth: now and then a particle that lies on it changes sides, and drips off below.
        for (k, s) in sheets.iter_mut().enumerate() {
            let Some(s) = s else { continue };
            let (v, luck) = (s.tri[0] as usize, (k as u32 ^ walls.tick.wrapping_mul(0x9E37_79B9)).wrapping_mul(0x85EB_CA51));
            if cloth.wet[v] > 0.8 && ((luck ^ luck >> 15) as f32) < cloth.soak[v].powi(2) * SEEP * dt * u32::MAX as f32 {
                s.plane.n = -s.plane.n;
            }
        }

        // From here on in the order of the grid.
        let grid = Grid::new(&self.x, h);
        let order = &grid.items;
        let pick = |i: usize| order[i] as usize;
        // One more particle, far away, fills up the groups.
        let mut x: Vec<V> = (0..n).map(|i| grid.at(i)).collect();
        x.push(V::splat(1e9));
        let mut blocks = std::mem::take(&mut self.blocks);
        blocks.resize_with(n.div_ceil(BLOCK), Block::default);
        blocks.par_iter_mut().enumerate().for_each(|(b, block)| gather(b * BLOCK, n, &grid, block));
        let slope = 3.0 / (h * full);
        // A slight pull where it is too thin keeps drops and threads together; much of it would break a stream of water into lumps.
        let pull = 0.02 + self.thick.iter().copied().fold(0.0, f32::max) * 0.07;
        // How much of its way along a wall it loses, whatever the length of the step.
        let stick: Vec<f32> = self.thick.iter().map(|t| if *t > 0.0 { 1.0 - (1.0 - t.sqrt() * 0.8).powf(dt * 200.0) } else { 0.0 }).collect();
        let mut pushes = vec![];
        // The one far away gives way to nobody.
        let (mut press_of, mut moves_of) = (vec![0f32; n + 1], vec![V::ZERO; n + 1]);
        for _ in 0..2 {
            press_of.par_chunks_mut(BLOCK).zip(&blocks).enumerate().for_each(|(b, (out, block))| press(b * BLOCK, block, &x, h, slope, full, pull, out));
            moves_of[..n].par_chunks_mut(BLOCK).zip(&blocks).enumerate().for_each(|(b, (out, block))| moves(b * BLOCK, block, &x, &press_of, h, slope, out));
            let (walls, v) = (&self.walls, &self.v);
            let given: Vec<(Vec<Push>, Vec<(usize, V)>)> = x[..n].par_chunks_mut(BLOCK).zip(moves_of.par_chunks(BLOCK)).enumerate().map(|(b, (x, moves))| {
                let (mut given, mut laid) = (vec![], vec![]);
                for (i, (x, moved)) in x.iter_mut().zip(moves).enumerate() {
                    let k = pick(b * BLOCK + i);
                    if self.held[k] {
                        continue;
                    }
                    *x += *moved;
                    if let Some(s) = sheets.get(k).and_then(|s| s.as_ref()) {
                        hold(&[s.plane], x, from[k], r, 0.0, stick[k], 1.0, f32::MAX, |p, moved| {
                            let most = (p.drift / dt - v[k]).length() + gravity.length() * dt * 10.0;
                            laid.push((k, (-moved / dt).clamp_length_max(most) * self.mass[k]));
                        });
                    }
                    if walls[k].near.is_empty() {
                        continue;
                    }
                    let at = *x;
                    hold(&walls[k].near, x, from[k], r, 0.0, stick[k], 1.0, self.gap * 0.1, |p, moved| {
                        if let Some(b) = p.body {
                            // No more than the particle had to give: one caught under a body would throw it into the air.
                            let most = (p.drift / dt - v[k]).length() + gravity.length() * dt * 10.0;
                            given.push((b, (-moved / dt).clamp_length_max(most) * self.mass[k], at));
                        }
                    });
                }
                (given, laid)
            }).collect();
            for (given, laid) in given {
                pushes.extend(given);
                for (k, impulse) in laid {
                    cloth.lay(&sheets[k].unwrap(), impulse, dt);
                }
            }
        }
        x[..n].par_iter_mut().enumerate().with_min_len(BLOCK).for_each(|(i, x)| {
            let k = pick(i);
            // As the nearest wall sees it, which may be falling, too.
            if let Some((d, with)) = self.walls[k].near.iter().map(|p| ((from[k] + p.drift - p.at).dot(p.n), from[k] + p.drift)).min_by(|a, b| a.0.total_cmp(&b.0)) {
                if d < 0.0 {
                    *x = with + (*x - with).clamp_length_max(self.gap * 1.2);
                } else if x.distance_squared(with) > d * d {
                    *x = walls.stop(from[k], *x);
                }
            }
        });
        // Being pushed out of somebody else is a correction, not a movement: nobody gets faster than what moves around him,
        // besides what weight and pressure add. Without this, water caught under a body explodes.
        let mut speed: Vec<f32> = (0..n).map(|i| self.v[pick(i)].length()).collect();
        speed.push(0.0);
        let mut v: Vec<V> = (0..n).into_par_iter().with_min_len(256).map(|i| {
            let k = pick(i);
            if self.held[k] {
                return self.v[k];
            }
            let most = blocks[i / BLOCK].near(i % BLOCK).iter().flatten().map(|&j| speed[j as usize]).fold(speed[i], f32::max);
            let sheet = sheets.get(k).and_then(|s| s.as_ref()).map(|s| &s.plane);
            let most = self.walls[k].near.iter().chain(sheet).map(|p| p.drift.length() / dt).fold(most, f32::max);
            ((x[i] - from[k]) / dt).clamp_length_max(most + gravity.length() * dt * 3.0)
        }).collect();
        v.push(V::ZERO);
        // Thickness: everybody goes along with the neighbours. More rounds for what hardly flows.
        let most = self.thick.iter().copied().fold(0.0, f32::max);
        let share: Vec<f32> = (0..n).into_par_iter().with_min_len(BLOCK).map(|i| if self.held[pick(i)] { 0.0 } else { (1.0 - (0.994 - self.thick[pick(i)] * 0.99).max(0.0).powf(dt * 240.0)).min(0.98) }).collect();
        let mut weights = std::mem::take(&mut self.weights);
        weights.resize_with(blocks.len(), Default::default);
        weights.par_iter_mut().zip(&blocks).enumerate().for_each(|(b, ((weights, rub), block))| weigh(b * BLOCK, block, &x, &v, &share, h, weights, rub));
        let (fast, squares) = weights.iter().fold((0f32, 0f32), |(a, b), w| (a.max(w.1[0]), b + w.1[1]));
        self.rub = fast.min((squares / n as f32).sqrt() * 3.0).max(fast * 0.5);
        let mut next = vec![V::ZERO; n + 1];
        for _ in 0..1 + (most * 9.0) as usize {
            next[..n].par_chunks_mut(BLOCK).zip(blocks.par_iter().zip(&weights)).enumerate().for_each(|(b, (out, (block, w)))| follow(b * BLOCK, block, &w.0, &v, out));
            std::mem::swap(&mut v, &mut next);
        }
        // Small waves of so little water die soon.
        let calm = (gravity.length() * self.gap).sqrt().max(1e-6);
        for i in 0..n {
            let k = pick(i);
            let slow = 1.0 - dt * 4.0 * (1.0 - v[i].length() / calm).max(0.0);
            (self.x[k], self.v[k]) = (x[i].lerp(from[k], self.rest), v[i] * slow * (1.0 - self.rest));
        }
        (self.blocks, self.weights) = (blocks, weights);
        self.graze = self.v.iter().zip(&self.walls).filter(|w| !w.1.near.is_empty()).map(|w| w.0.length()).fold(0.0, f32::max);
        pushes
    }
}
