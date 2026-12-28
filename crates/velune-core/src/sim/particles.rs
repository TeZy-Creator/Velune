//! Cloth and liquids as particles that are moved first and corrected afterwards (position based dynamics): never
//! exact, always stable, and quick enough for an ordinary computer.
use rapier3d::parry::query::PointQuery;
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
}

pub struct Walls {
    pub all: Vec<Wall>,
    /// Height below which nothing falls.
    pub floor: f32,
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
            out.push(Plane { at: V::new(x.x, x.y, self.floor), n: V::Z, drift: V::ZERO, friction: 0.5, body: None });
        }
        for w in &self.all {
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
                out.push(Plane { at, n: w.now.rotation * n, drift: at - w.was * hit.point, friction: w.friction, body: w.body });
            }
        }
        out
    }
}

/// Keeps `x` at least `r` away from the planes and slows it down along them: `grip` as dry things rub, `stick` as glue does.
/// What is inside a body already leaves by `calm` at most: pushed out at once it would shoot away, and the body, too.
#[allow(clippy::too_many_arguments)]
fn hold(planes: &Near, x: &mut V, from: V, r: f32, grip: f32, stick: f32, part: f32, calm: f32, mut push: impl FnMut(&Plane, V)) {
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
        // One empty cube all around, so that looking at the neighbours needs no checks.
        ((p - self.lo) / self.size).to_array().map(|x| x as i32 + 1)
    }

    fn new(x: &[V], size: f32) -> Grid {
        let (lo, hi) = x.iter().fold((x[0], x[0]), |(a, b), &p| (a.min(p), b.max(p)));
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
    fn around(&self, p: V, mut f: impl FnMut(usize)) {
        let c = self.cell(p);
        let mut look = |from: usize, to: usize| {
            let (from, to) = (self.start[from] as usize, self.start[to] as usize);
            let most = self.size * self.size;
            let [x, y, z] = [0, 1, 2].map(|k| &self.x[k][from..to]);
            let (fours, rest) = (x.as_chunks::<4>().0.len(), (to - from) / 4 * 4);
            for i in 0..fours {
                let (x, y, z) = (&x.as_chunks::<4>().0[i], &y.as_chunks::<4>().0[i], &z.as_chunks::<4>().0[i]);
                let mut far = [0f32; 4];
                for k in 0..4 {
                    far[k] = (p.x - x[k]) * (p.x - x[k]) + (p.y - y[k]) * (p.y - y[k]) + (p.z - z[k]) * (p.z - z[k]);
                }
                for (k, far) in far.iter().enumerate() {
                    if *far < most {
                        f(from + i * 4 + k);
                    }
                }
            }
            for j in from + rest..to {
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
}

/// Kilograms per square metre.
const WEAVE: f32 = 0.3;
/// Small steps inside each step: they make cloth firm for less work than repeated corrections.
const INNER: usize = 5;

impl Cloth {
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
        let h = dt / INNER as f32;
        let near: Vec<Near> = (0..n).into_par_iter().with_min_len(128)
            .map(|i| if self.held[i] { Near::new() } else { walls.near(self.x[i], self.skin[i] * 1.5 + (self.v[i].length() + gravity.length() * dt) * dt) }).collect();
        // Middles matter only where both ends are close to something.
        let middles: Vec<(Link, Near)> = self.links.par_iter().with_min_len(512)
            .filter(|l| l.skin && !near[l.a as usize].is_empty() && !near[l.b as usize].is_empty())
            .map(|l| (*l, walls.near((self.x[l.a as usize] + self.x[l.b as usize]) * 0.5, l.len))).filter(|m| !m.1.is_empty()).collect();
        let mut pushes = vec![];
        for _ in 0..INNER {
            let from = self.x.clone();
            for i in (0..n).filter(|&i| !self.held[i]) {
                // Light cloth in strong wind must not overshoot the speed of the air.
                let a = (force[i] / (area[i] * WEAVE)).clamp_length_max(wind.length() * 60.0 + 200.0);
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
                hold(planes, &mut x, (from[a] + from[b]) * 0.5, self.skin[a], self.grip[a], 0.0, 1.0 / INNER as f32, f32::MAX, |_, _| {});
                self.x[a] += (x - old) * !self.held[a] as u8 as f32;
                self.x[b] += (x - old) * !self.held[b] as u8 as f32;
            }
            for i in (0..n).filter(|&i| !near[i].is_empty()) {
                let at = self.x[i];
                hold(&near[i], &mut self.x[i], from[i], self.skin[i], self.grip[i], 0.0, 1.0 / INNER as f32, f32::MAX, |p, moved| {
                    if let Some(b) = p.body {
                        pushes.push((b, -moved * (area[i] * WEAVE / h), at));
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
    /// How far moving walls have come in all.
    pub travel: f32,
    /// The fastest anybody passes a neighbour.
    pub rub: f32,
    /// The fastest anybody near a wall moves.
    pub graze: f32,
}

/// Four neighbours at once: half of the time goes into roots and divisions, which processors do in fours.
type Four = [f32; 4];

/// Way from four neighbours to `p` and how long it is.
fn ways(p: V, x: &[V], js: &[u32; 4]) -> ([Four; 3], Four) {
    let mut d = [[0f32; 4]; 3];
    for k in 0..4 {
        let q = x[js[k] as usize];
        (d[0][k], d[1][k], d[2][k]) = (p.x - q.x, p.y - q.y, p.z - q.z);
    }
    let mut len = [0f32; 4];
    for k in 0..4 {
        len[k] = (d[0][k] * d[0][k] + d[1][k] * d[1][k] + d[2][k] * d[2][k]).sqrt().max(1e-9);
    }
    (d, len)
}

fn total(f: Four) -> f32 {
    f[0] + f[1] + f[2] + f[3]
}

/// What a particle knows about the walls around it, because asking takes long.
#[derive(Default)]
pub struct Seen {
    near: Near,
    from: V,
    travel: f32,
    /// How far it may go before it has to ask again.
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
        // Walls are only known around a particle; it must not get past what it knows.
        free.min(self.gap / self.graze.max(1e-3))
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

    /// Weight of all particles around one in a full liquid.
    fn full(&self) -> f32 {
        let (h, d) = (self.reach(), self.gap);
        let near = -3..=3i32;
        let all = near.clone().flat_map(|i| near.clone().flat_map(move |j| (-3..=3i32).map(move |k| V::new(i as f32, j as f32, k as f32) * d)));
        all.map(|p| (1.0 - p.length() / h).max(0.0).powi(3)).sum()
    }

    /// `travel`: how far any wall moves in this step.
    pub fn step(&mut self, walls: &Walls, travel: f32, dt: f32, gravity: V) -> Vec<Push> {
        let n = self.x.len();
        if n == 0 {
            return vec![];
        }
        let (h, r, full) = (self.reach(), self.gap * 0.5, self.full());
        let from = self.x.clone();
        for i in (0..n).filter(|&i| !self.held[i]) {
            self.v[i] = (self.v[i] + gravity * dt).clamp_length_max(h * 0.9 / dt);
            self.x[i] += self.v[i] * dt;
        }
        self.travel += travel;
        self.walls.resize_with(n, Seen::default);
        let (x, held, gone) = (&self.x, &self.held, self.travel);
        self.walls.par_iter_mut().enumerate().with_min_len(128).for_each(|(i, seen)| {
            let need = r * 1.5 + from[i].distance(x[i]);
            let moved = from[i].distance(seen.from) + gone - seen.travel;
            // Known planes last while nothing moves much; knowing that nothing is near lasts until it could be.
            let fresh = if seen.near.is_empty() { moved + need <= seen.good } else { travel == 0.0 && moved <= r * 0.15 && need <= seen.good };
            if !fresh && !held[i] {
                let good = need + self.gap;
                *seen = Seen { near: walls.near(from[i], good), from: from[i], travel: gone, good };
            }
        });

        // From here on in the order of the grid.
        let grid = Grid::new(&self.x, h);
        let order = &grid.items;
        let pick = |i: usize| order[i] as usize;
        // One more particle, far away, fills up the fours.
        let mut x: Vec<V> = (0..n).map(|i| grid.at(i)).collect();
        x.push(V::splat(1e9));
        let around: Vec<SmallVec<[[u32; 4]; 10]>> = (0..n).into_par_iter().with_min_len(128).map(|i| {
            let mut l = SmallVec::new();
            let (mut four, mut k) = ([n as u32; 4], 0);
            grid.around(grid.at(i), |j| if j != i {
                four[k] = j as u32;
                k += 1;
                if k == 4 {
                    l.push(four);
                    (four, k) = ([n as u32; 4], 0);
                }
            });
            if k > 0 {
                l.push(four);
            }
            l
        }).collect();
        let slope = 3.0 / (h * full);
        let mut pushes = vec![];
        for _ in 0..2 {
            let mut press: Vec<f32> = (0..n).into_par_iter().with_min_len(256).map(|i| {
                let (mut sum, mut all, mut own) = ([0f32; 4], [0f32; 4], [[0f32; 4]; 3]);
                for js in &around[i] {
                    let (d, len) = ways(x[i], &x, js);
                    for k in 0..4 {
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
                // The slight pull where it is too thin keeps drops and threads together.
                (sum / full - 1.0).max(-0.06) / (all + own.length_squared() + 0.02 * slope * slope)
            }).collect();
            press.push(0.0);
            let moves: Vec<V> = (0..n).into_par_iter().with_min_len(256).map(|i| {
                let mut m = [[0f32; 4]; 3];
                for js in &around[i] {
                    let (d, len) = ways(x[i], &x, js);
                    let other = js.map(|j| press[j as usize]);
                    for k in 0..4 {
                        let q = (1.0 - len[k] / h).max(0.0);
                        let g = (press[i] + other[k]) * slope * q * q / len[k];
                        m[0][k] += d[0][k] * g;
                        m[1][k] += d[1][k] * g;
                        m[2][k] += d[2][k] * g;
                    }
                }
                V::from_array(m.map(total)).clamp_length_max(h * 0.1)
            }).collect();
            for i in 0..n {
                let k = pick(i);
                if self.held[k] {
                    continue;
                }
                x[i] += moves[i];
                let at = x[i];
                hold(&self.walls[k].near, &mut x[i], from[k], r, 0.0, self.thick[k].sqrt() * 0.8, 1.0, self.gap * 0.1, |p, moved| {
                    if let Some(b) = p.body {
                        // No more than the particle had to give: one caught under a body would throw it into the air.
                        let most = (p.drift / dt - self.v[k]).length() + gravity.length() * dt * 10.0;
                        pushes.push((b, (-moved / dt).clamp_length_max(most) * self.mass[k], at));
                    }
                });
            }
        }
        for (i, x) in x[..n].iter_mut().enumerate() {
            let k = pick(i);
            if let Some(d) = self.walls[k].near.iter().map(|p| (from[k] - p.at).dot(p.n)).reduce(f32::min) {
                *x = from[k] + (*x - from[k]).clamp_length_max(d.max(self.gap * 1.2));
            }
        }
        // Being pushed out of somebody else is a correction, not a movement: nobody gets faster than what moves around him,
        // besides what weight and pressure add. Without this, water caught under a body explodes.
        let mut speed: Vec<f32> = (0..n).map(|i| self.v[pick(i)].length()).collect();
        speed.push(0.0);
        let mut v: Vec<V> = (0..n).into_par_iter().with_min_len(256).map(|i| {
            let k = pick(i);
            if self.held[k] {
                return self.v[k];
            }
            let most = around[i].iter().flatten().map(|&j| speed[j as usize]).fold(speed[i], f32::max);
            let most = self.walls[k].near.iter().map(|p| p.drift.length() / dt).fold(most, f32::max);
            ((x[i] - from[k]) / dt).clamp_length_max(most + gravity.length() * dt * 3.0)
        }).collect();
        v.push(V::ZERO);
        // Thickness: everybody goes along with the neighbours. More rounds for what hardly flows.
        let most = self.thick.iter().copied().fold(0.0, f32::max);
        let share: Vec<f32> = (0..n).map(|i| if self.held[pick(i)] { 0.0 } else { (1.0 - (0.994 - self.thick[pick(i)] * 0.99).max(0.0).powf(dt * 240.0)).min(0.98) }).collect();
        let weight: Vec<(SmallVec<[Four; 10]>, f32)> = (0..n).into_par_iter().with_min_len(256).map(|i| {
            let mut rub = 0f32;
            let mut w: SmallVec<[Four; 10]> = around[i].iter().map(|js| {
                let w = ways(x[i], &x, js).1.map(|len| (1.0 - len / h).max(0.0));
                let past = ways(v[i], &v, js).1;
                (0..4).for_each(|k| rub = rub.max(if w[k] > 0.0 { past[k] } else { 0.0 }));
                w
            }).collect();
            let k = share[i] / w.iter().map(|w| total(*w)).sum::<f32>().max(1e-9);
            w.iter_mut().flatten().for_each(|w| *w *= k);
            (w, rub)
        }).collect();
        self.rub = weight.iter().map(|w| w.1).fold(0.0, f32::max);
        for _ in 0..1 + (most * 9.0) as usize {
            let mut next: Vec<V> = (0..n).into_par_iter().with_min_len(256).map(|i| {
                let (mut sum, mut all) = (V::ZERO, 0.0);
                for (js, ws) in around[i].iter().zip(&weight[i].0) {
                    for k in 0..4 {
                        sum += v[js[k] as usize] * ws[k];
                        all += ws[k];
                    }
                }
                v[i] * (1.0 - all) + sum
            }).collect();
            next.push(V::ZERO);
            v = next;
        }
        for i in 0..n {
            (self.x[pick(i)], self.v[pick(i)]) = (x[i], v[i]);
        }
        self.graze = self.v.iter().zip(&self.walls).filter(|w| !w.1.near.is_empty()).map(|w| w.0.length()).fold(0.0, f32::max);
        pushes
    }
}
