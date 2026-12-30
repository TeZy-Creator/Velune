//! Fire, smoke, rain and the like. Where a particle is follows from its number and the time alone, so any moment can be asked for in
//! any order and nothing is kept between frames.

use std::collections::HashMap;
use std::f32::consts::TAU;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};

use crate::scene::Color;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectKind {
    #[default]
    Fire,
    Smoke,
    Steam,
    Explosion,
    Sparks,
    Fireworks,
    Rain,
    Snow,
    Dust,
    Confetti,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Effect {
    pub id: String,
    pub effect: EffectKind,
    pub matrix: [f32; 16],
    /// Width, depth and height, metres.
    pub size: [f32; 3],
    pub amount: f32,
    pub speed: f32,
    pub color: Option<Color>,
    pub start: f32,
    pub duration: f32,
    /// Where it was `TRAIL.0` seconds ago, twice that, …, beginning with now; empty when it stands still.
    pub trail: Vec<[f32; 16]>,
}

impl Default for Effect {
    fn default() -> Self {
        let matrix = Mat4::IDENTITY.to_cols_array();
        Self { id: String::new(), effect: EffectKind::Fire, matrix, size: [1.0; 3], amount: 1.0, speed: 1.0, color: None, start: 0.0, duration: 0.0, trail: vec![] }
    }
}

impl Effect {
    pub fn is_weather(&self) -> bool {
        matches!(self.effect, EffectKind::Rain | EffectKind::Snow | EffectKind::Dust)
    }

    pub(crate) fn bounds(&self) -> crate::Bounds {
        let [w, d, h] = self.size;
        crate::pick::transform_bounds(Mat4::from_cols_array(&self.matrix), (Vec3::new(-w * 0.5, -d * 0.5, 0.0), Vec3::new(w * 0.5, d * 0.5, h)))
    }
}

/// Seconds between the places in `Effect::trail`, and how many there are. The same as in velune-core's `view.rs`.
pub const TRAIL: (f32, usize) = (0.125, 40);

/// No effect draws more particles than this.
const MOST: f32 = 9000.0;

pub(crate) const PUFF: f32 = 0.0;
/// A tongue that points along `axis`, which tells how much longer than wide it is.
pub(crate) const FLAME: f32 = 1.0;
/// A line along `axis`.
pub(crate) const STREAK: f32 = 2.0;
pub(crate) const DOT: f32 = 3.0;
/// A scrap of paper with the normal `axis`.
pub(crate) const FLAKE: f32 = 4.0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Particle {
    pub pos: [f32; 3],
    /// Radius, metres.
    pub size: f32,
    pub axis: [f32; 3],
    pub shape: f32,
    /// Linear, with opacity.
    pub color: [f32; 4],
    /// Random number, share of its life that is over, light it gives, how much it hides what is behind.
    pub more: [f32; 4],
}

/// Light that an effect throws on the scene.
pub(crate) struct Glow {
    pub pos: Vec3,
    pub color: [f32; 3],
}

/// What is around the effects.
pub(crate) struct Around<'a> {
    /// Seconds of the timeline, or `None` for a scene at rest, where everything just goes on.
    pub time: Option<f32>,
    /// Seconds since the scene is shown, for the one at rest.
    pub clock: f32,
    pub wind: Vec3,
    /// How far something can fall from a point along a direction: (effect, from, unit direction, farthest).
    pub fall: &'a mut dyn FnMut(usize, Vec3, Vec3, f32) -> f32,
}

/// Numbers that belong to one particle.
#[derive(Clone, Copy)]
struct Dice(u32);

impl Dice {
    fn new(parts: [u32; 3]) -> Self {
        Dice(parts.iter().fold(0x9e37_79b9, |h, &p| (h ^ p).wrapping_mul(0x85eb_ca6b).rotate_left(13).wrapping_mul(0xc2b2_ae35)))
    }

    /// 0..1
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut z = self.0;
        z = (z ^ (z >> 15)).wrapping_mul(z | 1);
        z ^= z.wrapping_add((z ^ (z >> 7)).wrapping_mul(z | 61));
        ((z ^ (z >> 14)) >> 8) as f32 / 16_777_216.0
    }

    fn between(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }

    /// Evenly over a disc of radius 1.
    fn disc(&mut self) -> Vec3 {
        let (r, a) = (self.next().sqrt(), self.next() * TAU);
        Vec3::new(r * a.cos(), r * a.sin(), 0.0)
    }

    /// Evenly over the directions.
    fn ball(&mut self) -> Vec3 {
        let (z, a) = (self.between(-1.0, 1.0), self.next() * TAU);
        let r = (1.0 - z * z).sqrt();
        Vec3::new(r * a.cos(), r * a.sin(), z)
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let k = ((x - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

fn mix(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

/// Slow, aimless movement, about -1..1 on each axis.
fn drift(t: f32, seed: f32) -> Vec3 {
    let s = seed * 100.0;
    Vec3::new((t + s).sin() + (t * 2.3 + s * 1.7).sin() * 0.5, (t * 1.1 + s * 2.1).cos() + (t * 1.9 + s).sin() * 0.5, (t * 0.7 + s * 1.3).sin()) * 0.67
}

/// Rocket and paper colours, linear.
const BRIGHT: [[f32; 3]; 7] = [[1.0, 0.12, 0.08], [1.0, 0.55, 0.05], [1.0, 0.85, 0.2], [0.15, 0.8, 0.2], [0.08, 0.35, 1.0], [0.65, 0.12, 1.0], [1.0, 0.2, 0.55]];

struct Run<'a> {
    e: &'a Effect,
    n: usize,
    /// Seconds in which the effect lives; `speed` stretches them.
    t: f32,
    /// Second of `t` before and after which nothing begins.
    from: f32,
    until: f32,
    now: Mat4,
    size: Vec3,
    /// Uniform scale of the object.
    scale: f32,
    wind: Vec3,
}

/// One particle of a steady stream.
struct Born {
    dice: Dice,
    /// Seconds since its birth, and the share of its life.
    age: f32,
    k: f32,
    /// The object as it stood then.
    at: Mat4,
    /// Below 1 for the last one of an amount that is not whole.
    share: f32,
}

impl Run<'_> {
    /// The object `ago` seconds ago.
    fn place(&self, ago: f32) -> Mat4 {
        let x = (ago / TRAIL.0).max(0.0);
        let get = |i: usize| self.e.trail.get(i.min(self.e.trail.len().saturating_sub(1))).map_or(self.now, Mat4::from_cols_array);
        if self.e.trail.is_empty() {
            return self.now;
        }
        let (a, b, k) = (get(x as usize), get(x as usize + 1), x.fract());
        Mat4::from_cols(a.x_axis.lerp(b.x_axis, k), a.y_axis.lerp(b.y_axis, k), a.z_axis.lerp(b.z_axis, k), a.w_axis.lerp(b.w_axis, k))
    }

    /// Calls `f` for every particle that is alive when `count` of them always are. Each has a rhythm of its own, whatever the count.
    fn stream(&self, layer: u32, count: f32, (short, long): (f32, f32), mut f: impl FnMut(Born)) {
        let count = (count * self.e.amount).clamp(0.0, MOST);
        for i in 0..count.ceil() as u32 {
            let mut dice = Dice::new([self.n as u32, layer, i]);
            let (life, phase) = (dice.between(short, long), dice.next());
            let turn = (self.t / life - phase).floor();
            let birth = (turn + phase) * life;
            if birth < self.from || birth > self.until {
                continue;
            }
            let age = self.t - birth;
            let dice = Dice::new([dice.0, turn as i32 as u32, i]);
            f(Born { dice, age, k: age / life, at: self.place(age / self.e.speed), share: (count - i as f32).min(1.0) });
        }
    }

    fn tint(&self, natural: [f32; 3]) -> [f32; 3] {
        self.e.color.map_or(natural, Color::linear)
    }
}

fn particle(pos: Vec3, size: f32, shape: f32, color: [f32; 3], alpha: f32, more: [f32; 4]) -> Particle {
    Particle { pos: pos.into(), size, axis: [0.0; 3], shape, color: [color[0], color[1], color[2], alpha], more }
}

fn streak(pos: Vec3, along: Vec3, size: f32, color: [f32; 3], alpha: f32, more: [f32; 4]) -> Particle {
    Particle { axis: along.into(), ..particle(pos, size, STREAK, color, alpha, more) }
}

/// Everything there is to draw at one moment, and the light it gives.
pub(crate) fn particles(effects: &[Effect], around: &mut Around) -> (Vec<Particle>, Vec<Glow>) {
    let (mut out, mut glows) = (vec![], vec![]);
    for (n, e) in effects.iter().enumerate() {
        let now = Mat4::from_cols_array(&e.matrix);
        let speed = e.speed.max(1e-3);
        let once = e.effect == EffectKind::Explosion;
        let (t, from, until) = match around.time {
            // It ends, but what was in the air still lives its life.
            Some(t) => (t * speed, if e.start > 0.0 || once { e.start * speed } else { f32::MIN }, if e.duration > 0.0 { (e.start + e.duration) * speed } else { f32::MAX }),
            None if once => ((around.clock * speed + 0.32) % 4.5, 0.0, f32::MAX),
            None => (100.0 + around.clock * speed, f32::MIN, f32::MAX),
        };
        let run = Run { e, n, t, from, until, now, size: e.size.into(), scale: now.determinant().abs().cbrt().max(1e-6), wind: around.wind / speed };
        match e.effect {
            EffectKind::Fire => fire(&run, &mut out, &mut glows),
            EffectKind::Smoke => smoke(&run, &mut out),
            EffectKind::Steam => steam(&run, &mut out),
            EffectKind::Explosion => explosion(&run, &mut out, &mut glows),
            EffectKind::Sparks => sparks(&run, &mut out, &mut glows),
            EffectKind::Fireworks => fireworks(&run, &mut out, &mut glows),
            EffectKind::Rain | EffectKind::Snow | EffectKind::Confetti => falling(&run, around, &mut out),
            EffectKind::Dust => dust(&run, &mut out),
        }
    }
    (out, glows)
}

const FIRE: [f32; 3] = [1.0, 0.2, 0.025];

fn fire(r: &Run, out: &mut Vec<Particle>, glows: &mut Vec<Glow>) {
    let (w, h) = ((r.size.x + r.size.y) * 0.5 * r.scale, r.size.z * r.scale);
    let color = r.tint(FIRE);
    // Bigger fires move more slowly, as real ones do.
    let life = 0.75 * h.max(0.02).powf(0.35);
    let spread = Vec3::new(r.size.x, r.size.y, 0.0) * 0.5;
    r.stream(0, 110.0, (life * 0.6, life * 1.2), |mut b| {
        let on = b.dice.disc();
        let (seed, tall) = (b.dice.next(), b.dice.between(0.45, 1.0) * (1.0 - 0.45 * on.length_squared()));
        let inward = 1.0 - 0.8 * smoothstep(0.0, 0.9, b.k);
        let base = b.at.transform_point3(on * spread * 0.85 * inward);
        let sway = drift(r.t * 3.0 / life.max(0.1) * 0.6, seed * 0.13) * w * 0.12 * b.k;
        let pos = base + Vec3::Z * (h * tall * b.k.powf(0.85) + w * 0.12) + Vec3::new(sway.x, sway.y, 0.0) + r.wind * b.age * 0.35 * b.k;
        let size = w * b.dice.between(0.13, 0.22) * (0.6 + 0.7 * (b.k * 3.0).min(1.0)) * (1.0 - 0.5 * b.k);
        let lean = Vec3::new(sway.x, sway.y, 0.0) * 1.5 - (base - r.now.w_axis.truncate()) * 0.35 * Vec3::new(1.0, 1.0, 0.0) + r.wind * 0.12 * w;
        let along = (Vec3::Z * w * 0.4 + lean).normalize_or(Vec3::Z) * b.dice.between(1.6, 2.6);
        let alpha = smoothstep(0.0, 0.12, b.k) * (1.0 - smoothstep(0.55, 1.0, b.k)) * b.share;
        out.push(Particle { axis: along.into(), ..particle(pos, size, FLAME, color, alpha, [seed, b.k, 1.0, 0.7]) });
    });
    r.stream(1, 14.0, (life * 2.2, life * 3.2), |mut b| {
        let seed = b.dice.next();
        let base = b.at.transform_point3(b.dice.disc() * spread * 0.4);
        let pos = base + Vec3::Z * h * (0.75 + 1.7 * b.k) + drift(b.age * 1.3, seed) * w * 0.3 * b.k + r.wind * b.age * 0.6;
        let alpha = 0.16 * smoothstep(0.0, 0.25, b.k) * (1.0 - smoothstep(0.4, 1.0, b.k)) * b.share;
        out.push(particle(pos, w * (0.28 + 0.55 * b.k), PUFF, [0.05; 3], alpha, [seed, b.k, 0.0, 1.0]));
    });
    r.stream(2, 16.0, (life * 0.9, life * 2.4), |mut b| {
        let seed = b.dice.next();
        let base = b.at.transform_point3(b.dice.disc() * spread * 0.7);
        let at = |k: f32| base + Vec3::Z * h * (0.1 + 1.9 * k) + drift(k * 5.0, seed) * w * 0.45 * k + r.wind * b.age * 0.6;
        let pos = at(b.k);
        out.push(streak(pos, (at(b.k + 0.015) - pos).clamp_length_max(w * 0.06), w * 0.008, color, (1.0 - b.k) * b.share, [seed, b.k, 6.0, 0.0]));
    });
    if r.e.amount > 0.0 && r.t >= r.from && r.t <= r.until {
        let flicker = 0.85 + 0.15 * ((r.t * 11.0).sin() * (r.t * 7.3).sin() + (r.t * 23.0).sin() * 0.4);
        let power = 11.0 * w * h * r.e.amount.sqrt() * flicker;
        let color = mix(color, [1.0, 0.75, 0.4], 0.35).map(|c| c * power);
        glows.push(Glow { pos: r.now.transform_point3(Vec3::Z * r.size.z * 0.7), color });
    }
}

fn smoke(r: &Run, out: &mut Vec<Particle>) {
    let (w, h) = ((r.size.x + r.size.y) * 0.5 * r.scale, r.size.z * r.scale);
    let color = r.tint([0.22, 0.215, 0.21]);
    let life = 3.2 * (h / 3.0).max(0.02).powf(0.4);
    r.stream(0, 72.0, (life * 0.8, life * 1.25), |mut b| {
        let seed = b.dice.next();
        let base = b.at.transform_point3(b.dice.disc() * r.size * 0.5 * Vec3::new(0.7, 0.7, 0.0));
        let pos = base + Vec3::Z * h * b.k.powf(0.8) + drift(b.age * 1.1, seed) * w * (0.1 + 0.7 * b.k) + r.wind * b.age * (0.25 + 0.6 * b.k);
        let alpha = 0.4 * smoothstep(0.0, 0.28, b.k) * (1.0 - smoothstep(0.35, 1.0, b.k)) * b.share;
        out.push(particle(pos, w * (0.42 + 1.1 * b.k), PUFF, color, alpha, [seed, b.k, 0.0, 1.0]));
    });
}

fn steam(r: &Run, out: &mut Vec<Particle>) {
    let (w, h) = ((r.size.x + r.size.y) * 0.5 * r.scale, r.size.z * r.scale);
    let color = r.tint([0.9; 3]);
    let life = 2.2 * h.max(0.02).powf(0.3);
    r.stream(0, 30.0, (life * 0.7, life * 1.2), |mut b| {
        let seed = b.dice.next();
        let base = b.at.transform_point3(b.dice.disc() * r.size * 0.5 * Vec3::new(0.8, 0.8, 0.0));
        // Leaves the way the object points, then rises like all warm air.
        let up = b.at.transform_vector3(Vec3::Z).normalize_or(Vec3::Z).lerp(Vec3::Z, b.k.min(1.0));
        let curl = drift(b.age * 1.6 + r.t * 0.4, seed * 0.3) * w * (0.1 + 0.8 * b.k);
        let pos = base + up * h * b.k.powf(0.85) + Vec3::new(curl.x, curl.y, 0.0) + r.wind * b.age * 0.4 * b.k;
        let alpha = 0.17 * smoothstep(0.0, 0.2, b.k) * (1.0 - smoothstep(0.3, 1.0, b.k)) * b.share;
        out.push(particle(pos, w * (0.3 + 0.55 * b.k), PUFF, color, alpha, [seed, b.k, 0.0, 1.0]));
    });
}

/// Flies off with a push that the air soon takes away.
fn braked(speed: Vec3, age: f32, drag: f32) -> Vec3 {
    speed * ((1.0 - (-drag * age).exp()) / drag)
}

fn explosion(r: &Run, out: &mut Vec<Particle>, glows: &mut Vec<Glow>) {
    let age = r.t - r.from;
    if !(0.0..4.5).contains(&age) {
        return;
    }
    let radius = (r.size.x + r.size.y + r.size.z) / 6.0 * r.scale;
    let at = r.place(age / r.e.speed).transform_point3(Vec3::ZERO);
    let color = r.tint(FIRE);
    let slow = radius.max(0.05).sqrt().min(3.0) * 0.7;
    let each = |layer: u32, count: f32, f: &mut dyn FnMut(Dice)| {
        for i in 0..(count * r.e.amount).min(MOST) as u32 {
            f(Dice::new([r.n as u32, layer, i]));
        }
    };
    each(0, 90.0, &mut |mut d| {
        let (mut dir, seed, life) = (d.ball(), d.next(), d.between(0.5, 1.25) * slow);
        dir.z = dir.z.abs() * 1.1 - 0.05;
        let k = age / life;
        if k < 1.0 {
            let reach = radius * d.between(0.3, 0.95);
            let pos = at + dir * reach * (1.0 - (-6.0 * k).exp()) + Vec3::Z * radius * 0.45 * k * k;
            let alpha = smoothstep(0.0, 0.04, k) * (1.0 - smoothstep(0.35, 1.0, k));
            out.push(particle(pos, radius * d.between(0.22, 0.4) * (0.35 + (k * 5.0).min(1.0) * 0.65 + 0.2 * k), FLAME, color, alpha, [seed, k, 1.15, 0.95]));
        }
    });
    each(1, 70.0, &mut |mut d| {
        let (mut dir, seed, life) = (d.ball(), d.next(), d.between(1.6, 3.2) * slow.max(0.6));
        dir.z = dir.z.abs();
        let k = (age - 0.12 * slow) / life;
        if (0.0..1.0).contains(&k) {
            let pos = at + dir * radius * d.between(0.35, 1.0) * (1.0 - (-5.0 * k).exp()) + Vec3::Z * radius * 0.9 * k + drift(k * 3.0, seed) * radius * 0.12 + r.wind * age * 0.6;
            let alpha = 0.62 * smoothstep(0.0, 0.15, k) * (1.0 - smoothstep(0.3, 1.0, k));
            // Still glowing from inside at first.
            out.push(particle(pos, radius * (0.24 + 0.3 * k), PUFF, [0.055, 0.05, 0.047], alpha, [seed, k, 0.7 * (1.0 - smoothstep(0.0, 0.16, k)), 1.0]));
        }
    });
    each(2, 110.0, &mut |mut d| {
        let (mut dir, life) = (d.ball(), d.between(0.5, 1.5) * slow);
        dir.z = dir.z.abs() + 0.15;
        let v = dir * radius * d.between(2.0, 6.5) / slow;
        let fly = |t: f32| at + braked(v, t, 1.6) - Vec3::Z * 4.9 * t * t;
        if age < life {
            let pos = fly(age);
            out.push(streak(pos, (fly(age + 0.02) - pos) * 1.2, radius * 0.006, color, 1.0 - age / life, [d.next(), age / life, 8.0, 0.0]));
        }
    });
    // Dust chased along the ground.
    each(3, 40.0, &mut |mut d| {
        let (a, seed, k) = (d.next() * TAU, d.next(), age / (d.between(1.0, 2.0) * slow));
        if k < 1.0 {
            let pos = at + Vec3::new(a.cos(), a.sin(), 0.06 + 0.1 * k) * radius * d.between(0.8, 1.7) * (1.0 - (-4.0 * k).exp());
            out.push(particle(pos, radius * (0.12 + 0.2 * k), PUFF, [0.2, 0.17, 0.14], 0.25 * (1.0 - k) * smoothstep(0.0, 0.1, k), [seed, k, 0.0, 1.0]));
        }
    });
    let flash = (-age * 7.0 / slow).exp();
    if age < 0.25 * slow {
        out.push(particle(at + Vec3::Z * radius * 0.2, radius * 1.1, DOT, mix(color, [1.0, 0.8, 0.5], 0.6), flash, [0.0, 0.0, 5.0, 0.0]));
    }
    let power = radius * radius * 90.0 * (flash + 0.12 * (-age * 2.2 / slow).exp());
    if power > 0.02 {
        glows.push(Glow { pos: at + Vec3::Z * radius * 0.4, color: mix(color, [1.0, 0.8, 0.5], 0.4).map(|c| c * power) });
    }
}

fn sparks(r: &Run, out: &mut Vec<Particle>, glows: &mut Vec<Glow>) {
    let (w, h) = ((r.size.x + r.size.y) * 0.5 * r.scale, r.size.z * r.scale);
    let color = r.tint([1.0, 0.42, 0.08]);
    // As fast as it takes to get as high as the box.
    let push = (2.0 * 9.81 * h).sqrt();
    let life = (push / 9.81 * 1.7).max(0.15);
    r.stream(0, 170.0, (life * 0.35, life), |mut b| {
        let mut aside = b.dice.disc();
        aside *= 0.55 + 0.45 * aside.length();
        let dir = b.at.transform_vector3(Vec3::new(aside.x, aside.y, 1.0)).normalize_or(Vec3::Z);
        let from = b.at.transform_point3(b.dice.disc() * r.size * 0.5 * Vec3::new(1.0, 1.0, 0.0));
        let v = dir * push * b.dice.between(0.35, 1.0);
        let floor = from.z.min(r.now.w_axis.z);
        let fly = |t: f32| {
            let mut p = from + braked(v, t, 0.5) + Vec3::NEG_Z * 4.9 * t * t + r.wind * t * 0.2;
            // Jumps a little where it lands.
            if p.z < floor {
                p.z = floor + (floor - p.z) * 0.25;
            }
            p
        };
        let pos = fly(b.age);
        let long = (fly(b.age + 0.012) - pos).clamp_length_max(h * 0.15);
        let hot = mix([1.0, 0.85, 0.6], color, smoothstep(0.0, 0.4, b.k));
        out.push(streak(pos, long, (h * 0.0035).max(w * 0.01), hot, (1.0 - b.k * b.k) * b.share, [b.dice.next(), b.k, 6.0, 0.0]));
    });
    if r.e.amount > 0.0 && r.t >= r.from && r.t <= r.until {
        let flicker = 0.6 + 0.4 * (r.t * 41.0).sin() * (r.t * 27.0).sin();
        glows.push(Glow { pos: r.now.transform_point3(Vec3::Z * r.size.z * 0.3), color: mix(color, [1.0; 3], 0.3).map(|c| c * 1.6 * h * h * flicker) });
    }
}

fn fireworks(r: &Run, out: &mut Vec<Particle>, glows: &mut Vec<Glow>) {
    let (w, h) = ((r.size.x + r.size.y) * 0.5 * r.scale, r.size.z * r.scale);
    let slow = (h / 14.0).max(0.01).sqrt();
    let rise = 0.95 * slow;
    let (mut own, mut lights) = (vec![], vec![]);
    r.stream(0, 5.0, (2.5 * slow, 3.4 * slow), |mut b| {
        let from = b.at.transform_point3(b.dice.disc() * r.size * 0.5 * Vec3::new(0.35, 0.35, 0.0));
        let to = b.at.transform_point3(b.dice.disc() * r.size * 0.5 * Vec3::new(0.65, 0.65, 0.0) + Vec3::Z * r.size.z * b.dice.between(0.62, 0.9));
        let pick = |x: f32| BRIGHT[(x * BRIGHT.len() as f32) as usize % BRIGHT.len()];
        let (one, two) = (b.dice.next(), b.dice.next());
        let color = r.tint(pick(one));
        let second = if r.e.color.is_some() || two < 0.5 { color } else { pick(two * 2.0) };
        let climb = |k: f32| from.lerp(to, 1.0 - (1.0 - k) * (1.0 - k));
        if b.age < rise {
            for i in 0..14 {
                let k = b.age / rise - i as f32 * 0.018;
                if k > 0.0 {
                    let pos = climb(k);
                    own.push(streak(pos, (climb(k + 0.02) - pos) * 0.8, h * 0.0016, [1.0, 0.6, 0.25], b.share * (1.0 - i as f32 / 14.0), [0.0, k, 7.0, 0.0]));
                }
            }
            return;
        }
        let (age, reach) = (b.age - rise, w * b.dice.between(0.24, 0.36));
        let life = b.dice.between(1.5, 2.0) * slow;
        let ring = two > 0.8;
        for i in 0..150 {
            let mut d = Dice::new([b.dice.0, 7, i]);
            let mut dir = d.ball();
            if ring && i % 3 != 0 {
                dir = Vec3::new(dir.x, dir.y, dir.z * 0.08).normalize_or(Vec3::X);
            }
            let (own_life, far) = (life * d.between(0.7, 1.0), d.between(0.88, 1.0));
            let k = age / own_life;
            if k >= 1.0 {
                continue;
            }
            let fly = |t: f32| to + braked(dir * reach * 2.6 / slow * far, t, 2.6 / slow) - Vec3::Z * 1.1 / slow * t * t * h / 14.0;
            let pos = fly(age);
            let back = fly((age - 0.16 * slow).max(0.0)) - pos;
            let twinkle = if k > 0.55 { 0.45 + 0.55 * (age * 38.0 / slow + d.next() * TAU).sin() } else { 1.0 };
            let c = mix([1.0, 0.95, 0.85], if i % 3 == 0 { second } else { color }, smoothstep(0.0, 0.15, k));
            own.push(streak(pos, back, h * 0.0022, c, (1.0 - k * k) * twinkle * b.share, [d.next(), k, 4.5, 0.0]));
        }
        let flash = (-age * 5.0 / slow).exp() + 0.15 * (1.0 - age / life).max(0.0);
        lights.push(Glow { pos: to, color: mix(color, [1.0; 3], 0.3).map(|c| c * flash * h * h * 0.9) });
    });
    out.append(&mut own);
    glows.append(&mut lights);
}

/// Rain, snow and confetti: from the top of the box to its bottom, or to what is in the way.
fn falling(r: &Run, around: &mut Around, out: &mut Vec<Particle>) {
    let kind = r.e.effect;
    let small = r.scale;
    // Particles per square metre and metre of height, speed, how much of the wind they take, and how long they lie there.
    let (dense, speed, light, rest) = match kind {
        EffectKind::Rain => (5.0, 8.5, 0.35, 0.16),
        EffectKind::Snow => (7.0, 1.05, 0.8, 0.9),
        _ => (10.0, 1.25, 0.6, 1.8),
    };
    let sized = Vec3::new(r.now.x_axis.truncate().length(), r.now.y_axis.truncate().length(), r.now.z_axis.truncate().length()) * r.size;
    let (area, high) = (sized.x * sized.y, sized.z);
    let fall = Vec3::NEG_Z * speed + Vec3::new(r.wind.x, r.wind.y, 0.0) * light;
    let (dir, pace) = (fall.normalize(), fall.length());
    let whole = high * pace / speed;
    let time = whole / pace;
    let count = (area * high * dense * (time + rest) / time).min(MOST);
    let color = r.tint(match kind {
        EffectKind::Rain => [0.95, 1.0, 1.05],
        _ => [0.95, 0.97, 1.0],
    });
    r.stream(0, count, (time * 0.85 + rest, time * 1.2 + rest), |mut b| {
        let life = b.age / b.k.max(1e-6);
        let pace = whole / (life - rest).max(1e-3);
        let on = Vec3::new(b.dice.next() - 0.5, b.dice.next() - 0.5, 0.0);
        // Falls away from the wind, so that the middle of its way is inside the box.
        let top = r.now.transform_point3(on * r.size + Vec3::Z * r.size.z) - Vec3::new(dir.x, dir.y, 0.0) * whole * 0.5;
        let far = (around.fall)(r.n, top, dir, whole);
        let (gone, seed) = (pace * b.age, b.dice.next());
        let down = gone >= far;
        let lying = b.age - far / pace;
        if down && lying > rest {
            return;
        }
        let pos = top + dir * gone.min(far);
        match kind {
            EffectKind::Rain if !down => {
                let long = dir * (0.32 * small).min(gone * 0.5).min(far - gone + 0.02);
                out.push(streak(pos, long, 0.0032 * small, color, 0.5 * b.share, [seed, b.k, 0.0, 1.0]));
            }
            EffectKind::Rain => {
                let k = lying / rest;
                for i in 0..2 {
                    let a = (seed + i as f32 * 0.45) * TAU;
                    let hop = Vec3::new(a.cos() * 0.05 * k, a.sin() * 0.05 * k, 0.012 + 0.09 * k * (1.0 - k)) * small;
                    out.push(particle(pos + hop, 0.006 * small, DOT, color, 0.5 * (1.0 - k) * b.share, [seed, k, 0.0, 1.0]));
                }
            }
            EffectKind::Snow => {
                let sway = drift(b.age * 1.7, seed) * 0.16 * smoothstep(0.0, 0.3, far - gone);
                let fade = if down { 1.0 - lying / rest } else { smoothstep(0.0, 0.08, b.k) };
                let size = (0.01 + 0.014 * b.dice.next() * b.dice.next()) * small;
                out.push(particle(pos + sway * small + Vec3::Z * size * 0.6, size, DOT, color, 0.95 * fade * b.share, [seed, b.k, 0.0, 1.0]));
            }
            _ => {
                let i = (seed * BRIGHT.len() as f32) as usize % BRIGHT.len();
                let color = r.tint(BRIGHT[i].map(|c| c * 0.8));
                let still = far - gone;
                let sway = drift(b.age * 2.6, seed) * 0.13 * smoothstep(0.0, 0.3, still);
                let turn = b.age * b.dice.between(3.0, 7.0) + seed * TAU;
                let lean = b.dice.next() * TAU;
                let normal = if down { Vec3::new(lean.cos() * 0.15, lean.sin() * 0.15, 1.0) } else { Vec3::new(turn.sin() * lean.cos(), turn.sin() * lean.sin(), turn.cos()) };
                let fade = if down { 1.0 - smoothstep(0.7, 1.0, lying / rest) } else { smoothstep(0.0, 0.05, b.k) };
                let p = particle(pos + (sway + Vec3::Z * 0.004) * small, 0.016 * small, FLAKE, color, fade * b.share, [seed, b.k, 0.0, 1.0]);
                out.push(Particle { axis: normal.normalize().into(), ..p });
            }
        }
    });
}

fn dust(r: &Run, out: &mut Vec<Particle>) {
    let color = r.tint([1.0, 0.95, 0.85]);
    let count = (r.size.x * r.size.y * r.size.z * r.now.determinant().abs() * 7.0).min(MOST);
    r.stream(0, count, (6.0, 11.0), |mut b| {
        let on = Vec3::new(b.dice.next() - 0.5, b.dice.next() - 0.5, b.dice.next());
        let seed = b.dice.next();
        let pos = r.now.transform_point3(on * r.size) + drift(r.t * 0.35, seed) * 0.12 * r.scale + (Vec3::Z * -0.02 + r.wind * 0.15) * b.age;
        let alpha = smoothstep(0.0, 0.2, b.k) * (1.0 - smoothstep(0.8, 1.0, b.k)) * 0.75 * b.share;
        out.push(particle(pos, b.dice.between(0.002, 0.005) * r.scale, DOT, color, alpha, [seed, b.k, 0.0, 1.0]));
    });
}

/// How far drops fall, remembered for each hand's breadth of ground until the scene changes.
#[derive(Default)]
pub(crate) struct Roofs {
    known: HashMap<(usize, i32, i32), f32>,
    /// The boxes and the directions they were looked up for.
    of: Vec<([f32; 16], [f32; 3])>,
    dirs: HashMap<usize, Vec3>,
}

impl Roofs {
    pub fn clear(&mut self) {
        self.known.clear();
    }

    pub fn check(&mut self, effects: &[Effect]) {
        let same = self.of.len() == effects.len() && self.of.iter().zip(effects).all(|(a, e)| *a == (e.matrix, e.size));
        if !same {
            self.of = effects.iter().map(|e| (e.matrix, e.size)).collect();
            self.clear();
        }
    }

    pub fn fall(&mut self, n: usize, from: Vec3, dir: Vec3, far: f32, cast: impl Fn(Vec3, Vec3, f32) -> Option<f32>) -> f32 {
        const CELL: f32 = 0.12;
        if self.dirs.insert(n, dir).is_none_or(|old| old != dir) {
            self.known.retain(|k, _| k.0 != n);
        }
        let cell = [from.x, from.y].map(|x| (x / CELL).floor());
        let middle = Vec3::new((cell[0] + 0.5) * CELL, (cell[1] + 0.5) * CELL, from.z);
        *self.known.entry((n, cell[0] as i32, cell[1] as i32)).or_insert_with(|| cast(middle, dir, far).unwrap_or(far))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [EffectKind; 10] = [
        EffectKind::Fire, EffectKind::Smoke, EffectKind::Steam, EffectKind::Explosion, EffectKind::Sparks,
        EffectKind::Fireworks, EffectKind::Rain, EffectKind::Snow, EffectKind::Dust, EffectKind::Confetti,
    ];

    fn at(e: Effect, time: Option<f32>, far: f32) -> Vec<Particle> {
        let mut fall = |_: usize, _: Vec3, _: Vec3, most: f32| most.min(far);
        particles(&[e], &mut Around { time, clock: 0.0, wind: Vec3::ZERO, fall: &mut fall }).0
    }

    #[test]
    fn a_moment_is_always_the_same_and_sound() {
        for effect in ALL {
            let e = Effect { effect, size: [3.0, 2.0, 2.0], ..Default::default() };
            for time in [None, Some(0.4), Some(7.3)] {
                let (a, b) = (at(e.clone(), time, 9.0), at(e.clone(), time, 9.0));
                assert_eq!(bytemuck::cast_slice::<_, u8>(&a), bytemuck::cast_slice::<_, u8>(&b));
                assert!(!a.is_empty() || (effect == EffectKind::Explosion && time == Some(7.3)), "{effect:?} at {time:?}");
                for p in a {
                    let all: [f32; 16] = bytemuck::cast(p);
                    assert!(all.iter().all(|x| x.is_finite()) && p.size > 0.0 && (-0.2..=1.0).contains(&p.color[3]), "{effect:?} {p:?}");
                    assert!(Vec3::from(p.pos).length() < 12.0, "{effect:?} {p:?}");
                }
            }
        }
    }

    #[test]
    fn begins_ends_and_grows() {
        let e = Effect { start: 2.0, duration: 3.0, ..Default::default() };
        assert!(at(e.clone(), Some(1.9), 9.0).is_empty());
        assert!(at(e.clone(), Some(4.0), 9.0).len() > 60);
        assert!(at(e.clone(), Some(12.0), 9.0).is_empty());
        let count = |amount: f32| at(Effect { amount, ..Default::default() }, Some(4.0), 9.0).len();
        assert!(count(2.0) > count(1.0) && count(1.0) > count(0.3) && count(0.0) == 0);
        // Rain is under way at the start and stops at a roof.
        let rain = at(Effect { effect: EffectKind::Rain, size: [4.0, 4.0, 5.0], ..Default::default() }, Some(0.0), 2.0);
        assert!(rain.len() > 50 && rain.iter().all(|p| p.pos[2] > 2.9));
    }

    #[test]
    fn roofs_are_looked_up_once() {
        let (mut roofs, asked) = (Roofs::default(), std::cell::Cell::new(0));
        let mut fall = |n, dir: Vec3| roofs.fall(n, Vec3::Z, dir, 5.0, |_, _, _| { asked.set(asked.get() + 1); Some(2.0) });
        for _ in 0..3 {
            assert_eq!((fall(0, Vec3::NEG_Z), fall(1, Vec3::NEG_X)), (2.0, 2.0));
        }
        assert_eq!(asked.get(), 2);
        fall(0, Vec3::NEG_Y);
        assert_eq!(asked.get(), 3);
    }

    #[test]
    fn smoke_stays_where_its_source_has_been() {
        let trail = (0..TRAIL.1).map(|k| Mat4::from_translation(Vec3::X * -(k as f32)).to_cols_array()).collect();
        let e = Effect { effect: EffectKind::Smoke, size: [0.2, 0.2, 2.0], trail, ..Default::default() };
        let far = at(e, Some(9.0), 9.0).iter().map(|p| p.pos[0]).fold(0.0, f32::min);
        assert!(far < -8.0, "{far}");
    }
}
