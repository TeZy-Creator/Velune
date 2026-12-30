//! Plays an animation baked by velune-core (`view::bake`): no geometry, no parsing and no requests per frame.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use serde::Deserialize;

use crate::effects::{Effect, TRAIL};
use crate::scene::*;

type Matrix = [f32; 16];

#[derive(Deserialize)]
struct Shape {
    key: String,
    materials: Vec<Option<String>>,
    two_sided: bool,
}

#[derive(Deserialize)]
struct Moving {
    id: String,
    matrix: Matrix,
    bones: Vec<Matrix>,
    path: Option<usize>,
    bone_paths: Vec<Option<usize>>,
    shown: Option<Vec<u8>>,
    visible: bool,
    shapes: Vec<Shape>,
    picks: Option<Vec<usize>>,
}

#[derive(Deserialize)]
struct Beam {
    color: Color,
    intensity: f32,
    angle: f32,
    softness: f32,
}

#[derive(Deserialize)]
struct MovedLight {
    light: usize,
    path: Option<usize>,
    props: Option<Vec<Beam>>,
}

#[derive(Clone, Deserialize)]
struct Lens {
    fov: f32,
    aperture: f32,
    focus: Option<f32>,
}

#[derive(Deserialize)]
struct Eye {
    id: String,
    matrix: Matrix,
    camera: Lens,
    path: Option<usize>,
    props: Option<Vec<Lens>>,
}

#[derive(Deserialize)]
struct MovedEffect {
    look: Effect,
    path: Option<usize>,
    looks: Option<Vec<Effect>>,
    shown: Option<Vec<u8>>,
}

#[derive(Deserialize)]
struct Head {
    fps: f32,
    frames: usize,
    objects: Vec<Moving>,
    lights: Vec<Light>,
    suns: Option<Vec<Light>>,
    moved_lights: Vec<MovedLight>,
    cameras: Vec<Eye>,
    #[serde(default)]
    effects: Vec<MovedEffect>,
    materials: HashMap<String, Material>,
    material_series: HashMap<String, Vec<Material>>,
    environment: Environment,
    environment_series: Option<Vec<Environment>>,
}

pub struct Clip {
    head: Head,
    data: Vec<Matrix>,
}

/// Between two samples. Lengths of the axes are blended apart, so that fast turns do not shrink things.
fn between(a: &Matrix, b: &Matrix, k: f32) -> Matrix {
    let (a, b) = (Mat4::from_cols_array(a), Mat4::from_cols_array(b));
    let axis = |i: usize| {
        let (p, q) = (a.col(i).truncate(), b.col(i).truncate());
        (p.lerp(q, k).normalize_or_zero() * (p.length() + (q.length() - p.length()) * k)).extend(0.0)
    };
    Mat4::from_cols(axis(0), axis(1), axis(2), a.w_axis.lerp(b.w_axis, k)).to_cols_array()
}

impl Clip {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let n = u32::from_le_bytes(bytes.get(..4).context("clip: truncated")?.try_into()?) as usize;
        let head: Head = serde_json::from_slice(bytes.get(4..4 + n).context("clip: truncated")?)?;
        let rest = &bytes[4 + n..];
        ensure!(rest.len().is_multiple_of(64), "clip: matrices are cut off");
        let data: Vec<Matrix> = bytemuck::pod_collect_to_vec(rest);
        let count = head.frames;
        ensure!(count > 0 && head.fps > 0.0, "clip: no frames");
        // Checked once here, so that playing can index freely.
        let fits = |c: &Option<usize>| c.is_none_or(|c| (c + 1) * count <= data.len());
        let long = |n: Option<usize>| n.is_none_or(|n| n == count);
        let objects = head.objects.iter().all(|o| {
            let picks = o.picks.as_ref().is_none_or(|p| p.iter().all(|&p| p < o.shapes.len()));
            let paths = fits(&o.path) && o.bone_paths.iter().all(fits) && o.bone_paths.len() == o.bones.len();
            paths && picks && !o.shapes.is_empty() && long(o.picks.as_ref().map(Vec::len)) && long(o.shown.as_ref().map(Vec::len))
        });
        let lights = head.moved_lights.iter().all(|l| l.light < head.lights.len() && fits(&l.path) && long(l.props.as_ref().map(Vec::len)));
        let cameras = head.cameras.iter().all(|c| fits(&c.path) && long(c.props.as_ref().map(Vec::len)));
        let effects = head.effects.iter().all(|e| fits(&e.path) && long(e.looks.as_ref().map(Vec::len)) && long(e.shown.as_ref().map(Vec::len)));
        let looks = head.material_series.values().all(|m| m.len() == count)
            && long(head.environment_series.as_ref().map(Vec::len))
            && long(head.suns.as_ref().map(Vec::len))
            && !head.lights.is_empty();
        ensure!(objects && lights && cameras && effects && looks, "clip: does not match its header");
        Ok(Self { head, data })
    }

    /// Everything the clip shows, at its first frame.
    pub fn scene(&self, options: Options) -> Scene {
        let h = &self.head;
        let object = |o: &Moving| Object { id: o.id.clone(), matrix: o.matrix, bones: o.bones.clone(), ..Default::default() };
        Scene {
            objects: h.objects.iter().map(object).collect(),
            materials: h.materials.clone(),
            lights: h.lights.clone(),
            environment: h.environment.clone(),
            options,
            ..Default::default()
        }
    }

    /// Whether an object of the scene never moves or changes.
    pub(crate) fn still(&self, object: usize) -> bool {
        let o = &self.head.objects[object];
        o.path.is_none() && o.picks.is_none() && o.shown.is_none() && o.bone_paths.iter().all(Option::is_none)
    }

    pub fn meshes(&self) -> HashSet<String> {
        self.head.objects.iter().flat_map(|o| &o.shapes).map(|s| s.key.clone()).collect()
    }

    pub fn duration(&self) -> f32 {
        (self.head.frames - 1) as f32 / self.head.fps
    }

    fn matrix(&self, channel: usize, (i, k): (usize, f32)) -> Matrix {
        let n = self.head.frames;
        let at = |i: usize| &self.data[channel * n + i.min(n - 1)];
        if k == 0.0 {
            return *at(i);
        }
        let place = |i: usize| Vec3::from_slice(&at(i)[12..15]);
        let step = place(i).distance(place(i + 1));
        // A jump, not a movement: cuts must not smear.
        if step > 0.05 && step > 8.0 * (place(i.saturating_sub(1)).distance(place(i)) + place(i + 1).distance(place(i + 2))) {
            return *at(i);
        }
        between(at(i), at(i + 1), k)
    }

    /// Moves the scene to a time. True if anything that casts shadows changed.
    pub fn apply(&self, scene: &mut Scene, seconds: f32) -> bool {
        let h = &self.head;
        let at = self.at(seconds);
        let i = at.0;
        let mut moved = false;
        for (o, m) in scene.objects.iter_mut().zip(&h.objects) {
            let shown = m.shown.as_ref().map_or(m.visible, |s| s[i] == 1);
            let shape = &m.shapes[m.picks.as_ref().map_or(0, |p| p[i])];
            let key = if shown { shape.key.as_str() } else { "" };
            if o.mesh != key {
                o.mesh = key.into();
                o.materials.clone_from(&shape.materials);
                o.two_sided = shape.two_sided;
                moved = true;
            }
            if let Some(c) = m.path {
                o.matrix = self.matrix(c, at);
                moved = true;
            }
            for (b, c) in o.bones.iter_mut().zip(&m.bone_paths).filter_map(|(b, c)| Some((b, (*c)?))) {
                *b = self.matrix(c, at);
                moved = true;
            }
        }
        if let Some(s) = &h.suns {
            scene.lights[0] = s[i].clone();
        }
        for l in &h.moved_lights {
            let to = &mut scene.lights[l.light];
            if let Some(c) = l.path {
                to.matrix = self.matrix(c, at);
            }
            if let Some(p) = l.props.as_ref().map(|p| &p[i]) {
                (to.color, to.intensity, to.angle, to.softness) = (p.color, p.intensity, p.angle, p.softness);
            }
        }
        for (k, s) in &h.material_series {
            scene.materials.insert(k.clone(), s[i].clone());
        }
        if let Some(e) = &h.environment_series {
            scene.environment = e[i].clone();
        }
        scene.time = Some(seconds);
        scene.effects.clear();
        for m in h.effects.iter().filter(|m| m.shown.as_ref().is_none_or(|s| s[i] == 1)) {
            let mut e = m.looks.as_ref().map_or(&m.look, |l| &l[i]).clone();
            if let Some(c) = m.path {
                e.matrix = self.matrix(c, at);
                e.trail = (0..TRAIL.1).map(|k| self.matrix(c, self.at(seconds - k as f32 * TRAIL.0))).collect();
            }
            scene.effects.push(e);
        }
        moved
    }

    fn at(&self, seconds: f32) -> (usize, f32) {
        let x = (seconds.max(0.0) * self.head.fps).min((self.head.frames - 1) as f32);
        // Rounding must not turn an exact frame into a blend.
        let near = x.round();
        if (x - near).abs() < 1e-3 { (near as usize, 0.0) } else { (x as usize, x.fract()) }
    }

    /// What a camera of the scene sees; `bounds` gives the focus where the camera sets none.
    pub fn camera(&self, id: &str, seconds: f32, bounds: Option<Bounds>) -> Option<Camera> {
        let c = self.head.cameras.iter().find(|c| c.id == id)?;
        let at = self.at(seconds);
        let m = Mat4::from_cols_array(&c.path.map_or(c.matrix, |p| self.matrix(p, at)));
        let lens = c.props.as_ref().map_or(&c.camera, |p| &p[at.0]);
        let eye = m.w_axis.truncate();
        let dir = -m.z_axis.truncate().normalize_or(Vec3::Z);
        let (center, radius) = bounds.map_or((eye + dir, 1.0), |(a, b)| ((a + b) * 0.5, (b - a).length() * 0.5));
        Some(Camera {
            eye: eye.into(),
            target: (eye + dir * radius.max(1.0)).into(),
            up: m.y_axis.truncate().normalize_or(Vec3::Z).into(),
            fov: lens.fov,
            ortho: None,
            focus: Some(lens.focus.unwrap_or((center - eye).dot(dir).max(0.1))),
            aperture: lens.aperture,
        })
    }
}
