use std::collections::HashMap;

use glam::{Mat4, Vec3, Vec4};
use serde::{Deserialize, Serialize};

/// sRGB colour written as "#rrggbb".
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub [u8; 3]);

impl Color {
    pub fn linear(self) -> [f32; 3] {
        self.0.map(|c| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
    }
}

impl TryFrom<String> for Color {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.strip_prefix('#')
            .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .map(|v| Color([(v >> 16) as u8, (v >> 8) as u8, v as u8]))
            .ok_or_else(|| format!("expected colour \"#rrggbb\", got {s:?}"))
    }
}

impl From<Color> for String {
    fn from(c: Color) -> String {
        format!("#{:02x}{:02x}{:02x}", c.0[0], c.0[1], c.0[2])
    }
}

const IDENTITY: [f32; 16] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Object {
    pub id: String,
    pub mesh: String,
    pub matrix: [f32; 16],
    pub materials: Vec<Option<String>>,
    pub selected: bool,
    pub ghost: bool,
    /// An open sheet: its back is shaded like its front instead of being tinted.
    pub two_sided: bool,
    /// For each bone the matrix from the mesh at rest to the world; `matrix` then only gives textures their size.
    pub bones: Vec<[f32; 16]>,
}

impl Default for Object {
    fn default() -> Self {
        Self { id: String::new(), mesh: String::new(), matrix: IDENTITY, materials: vec![], selected: false, ghost: false, two_sided: false, bones: vec![] }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Material {
    pub color: Color,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: Color,
    pub emissive_strength: f32,
    pub opacity: f32,
    /// A `velune_texture` name or "image:<id>".
    pub texture: Option<String>,
    /// Second colour of a pattern; a darker `color` when absent.
    pub color2: Option<Color>,
    /// Metres per repeat.
    pub texture_scale: f32,
    pub bump: f32,
    pub clearcoat: f32,
    /// Clear like water: what is behind shows through, bent and tinted by `color` with depth.
    pub transmission: f32,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            color: Color([0xb4; 3]),
            metallic: 0.0,
            roughness: 0.5,
            emissive: Color([0; 3]),
            emissive_strength: 0.0,
            opacity: 1.0,
            texture: None,
            color2: None,
            texture_scale: 1.0,
            bump: 1.0,
            clearcoat: 0.0,
            transmission: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LightKind {
    Sun,
    Point,
    Spot,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Light {
    pub kind: LightKind,
    pub matrix: [f32; 16],
    pub color: Color,
    pub intensity: f32,
    pub range: f32,
    /// Full cone angle of a spot, degrees.
    pub angle: f32,
    /// Penumbra width, 0..1.
    pub softness: f32,
}

impl Default for Light {
    fn default() -> Self {
        Self { kind: LightKind::Sun, matrix: IDENTITY, color: Color([255; 3]), intensity: 3.0, range: 0.0, angle: 45.0, softness: 0.3 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub sky: Color,
    pub horizon: Color,
    pub ground: Color,
    pub intensity: f32,
    /// A flat colour; `None` draws the sky.
    pub background: Option<Color>,
    /// Density per metre.
    pub fog: f32,
    pub exposure: f32,
    pub bloom: f32,
    pub ao: f32,
    /// Metres per second.
    pub wind: [f32; 3],
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            sky: Color([0x9f, 0xb4, 0xcc]),
            horizon: Color([0xc4, 0xcc, 0xd4]),
            ground: Color([0x4a, 0x46, 0x40]),
            intensity: 1.0,
            background: None,
            fog: 0.0,
            exposure: 1.0,
            bloom: 0.15,
            ao: 0.6,
            wind: [0.0; 3],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Low,
    Medium,
    #[default]
    High,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub grid: bool,
    pub wireframe: bool,
    pub edges: bool,
    pub quality: Quality,
}

impl Default for Options {
    fn default() -> Self {
        Self { grid: true, wireframe: false, edges: false, quality: Quality::High }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub objects: Vec<Object>,
    pub materials: HashMap<String, Material>,
    pub lights: Vec<Light>,
    pub effects: Vec<crate::effects::Effect>,
    /// Second of the timeline that effects show; `None` at rest, where they follow the clock.
    pub time: Option<f32>,
    pub environment: Environment,
    pub options: Options,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Camera {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub up: [f32; 3],
    /// Vertical, degrees.
    pub fov: f32,
    /// View height in metres; `None` is perspective.
    pub ortho: Option<f32>,
    /// Distance in focus, metres; `None` is the target.
    pub focus: Option<f32>,
    /// Depth of field: 0 off, 0.5 subtle, 2 strong.
    pub aperture: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { eye: [6.0, -8.0, 5.0], target: [0.0; 3], up: [0.0, 0.0, 1.0], fov: 40.0, ortho: None, focus: None, aperture: 0.0 }
    }
}

/// World axis-aligned box.
pub type Bounds = (Vec3, Vec3);

impl Camera {
    pub(crate) fn distance(&self) -> f32 {
        Vec3::from(self.eye).distance(self.target.into()).max(1e-4)
    }

    /// Unit vector from the target towards the camera.
    pub(crate) fn back(&self) -> Vec3 {
        (Vec3::from(self.eye) - Vec3::from(self.target)).try_normalize().unwrap_or(Vec3::Z)
    }

    pub fn view_proj(&self, width: u32, height: u32, bounds: Option<Bounds>) -> Mat4 {
        let (eye, back, dist) = (Vec3::from(self.eye), self.back(), self.distance());
        let mut up = Vec3::from(self.up).try_normalize().unwrap_or(Vec3::Z);
        if up.cross(back).length_squared() < 1e-6 {
            up = if back.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
        }
        let view = glam::camera::rh::view::look_at_mat4(eye, eye - back, up);
        let (centre, radius) = bounds.map_or((self.target.into(), 0.0), |(a, b)| ((a + b) * 0.5, (b - a).length() * 0.5));
        let reach = eye.distance(centre) + radius;
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        let proj = match self.ortho {
            Some(h) => {
                let h = h.abs().max(1e-4) * 0.5;
                let far = reach.max(dist) + h * 40.0;
                glam::camera::rh::proj::directx::orthographic(-h * aspect, h * aspect, -h, h, -far, far)
            }
            None => {
                let fov = self.fov.clamp(1.0, 170.0).to_radians();
                glam::camera::rh::proj::directx::perspective(fov, aspect, dist * 0.01, reach.max(dist * 50.0) + 10.0)
            }
        };
        proj * view
    }

    /// World ray through pixel (x, y), origin top left.
    pub fn ray(&self, width: u32, height: u32, x: f32, y: f32, bounds: Option<Bounds>) -> (Vec3, Vec3) {
        let inv = self.view_proj(width, height, bounds).inverse();
        let ndc = Vec4::new(x / width.max(1) as f32 * 2.0 - 1.0, 1.0 - y / height.max(1) as f32 * 2.0, 0.0, 1.0);
        let at = |z: f32| {
            let p = inv * Vec4::new(ndc.x, ndc.y, z, 1.0);
            p.truncate() / p.w
        };
        let near = at(0.0);
        // Halfway, not the far plane: f32 keeps far more precision there.
        (near, (at(0.5) - near).normalize_or_zero())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FaceSet {
    pub object: String,
    pub faces: Vec<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgeSet {
    pub object: String,
    pub edges: Vec<[u32; 2]>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PointSet {
    pub object: String,
    /// In the object's local (mesh) space.
    pub points: Vec<[f32; 3]>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hover {
    pub object: String,
    pub faces: Vec<u32>,
    pub edges: Vec<[u32; 2]>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Highlight {
    pub faces: Vec<FaceSet>,
    pub edges: Vec<EdgeSet>,
    pub verts: Vec<PointSet>,
    pub hover: Option<Hover>,
}
