//! Shadow maps in one atlas: the first sun on the left, two spots stacked on its right.

use glam::{Mat4, Vec3};

use crate::scene::{Bounds, Camera};
use crate::{STRIDE, pick};

pub(crate) const SLOTS: usize = 3;

pub(crate) struct Atlas {
    pub size: u32,
    pub view: wgpu::TextureView,
}

impl Atlas {
    pub fn new(device: &wgpu::Device, size: u32) -> Self {
        let view = crate::texture(
            device,
            (size + size / 2, size),
            crate::DEPTH,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        Atlas { size, view }
    }

    /// Pixel rectangle of a slot.
    pub fn tile(&self, slot: usize) -> (u32, u32, u32) {
        let s = self.size;
        if slot == 0 { (0, 0, s) } else { (s, (slot as u32 - 1) * s / 2, s / 2) }
    }

    /// The same rectangle in texture coordinates: offset, then scale.
    pub fn rect(&self, slot: usize) -> [f32; 4] {
        let (x, y, s) = self.tile(slot);
        let (w, h) = ((self.size + self.size / 2) as f32, self.size as f32);
        [x as f32 / w, y as f32 / h, s as f32 / w, s as f32 / h]
    }
}

/// Light matrices as they were last drawn, and one dynamic uniform slot for each.
pub(crate) struct Cache {
    pub drawn: Option<[Mat4; SLOTS]>,
    pub light: crate::Uniforms,
}

impl Cache {
    pub fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        Cache { drawn: None, light: crate::dynamic_uniforms(device, layout, &[(64, (SLOTS * STRIDE) as u64)]) }
    }
}

fn corners((a, b): Bounds) -> [Vec3; 8] {
    std::array::from_fn(|i| Vec3::new(
        if i & 1 == 0 { a.x } else { b.x },
        if i & 2 == 0 { a.y } else { b.y },
        if i & 4 == 0 { a.z } else { b.z },
    ))
}

/// Matrix of the sun and the world-space normal offset. Covers the casters, or only what the camera sees of
/// them when that is much smaller, so that close-ups stay sharp.
pub(crate) fn fit_sun(to_light: Vec3, casters: Bounds, camera: &Camera, view_proj: Mat4, size: u32) -> (Mat4, f32) {
    let up = if to_light.z.abs() > 0.99 { Vec3::Y } else { Vec3::Z };
    let look = glam::camera::rh::view::look_at_mat4(to_light, Vec3::ZERO, up);
    let around = |points: &[Vec3]| {
        points.iter().fold(None, |b, &p| {
            let p = look.transform_point3(p);
            pick::union(b, (p, p))
        })
    };
    let (lo, hi) = around(&corners(casters)).expect("eight corners");
    let radius = ((casters.1 - casters.0).length() * 0.5).max(1e-3);
    let middle = look.transform_point3((casters.0 + casters.1) * 0.5);

    // What the camera sees, no further than the farthest caster.
    let inverse = view_proj.inverse();
    let eye = Vec3::from(camera.eye);
    let reach = corners(casters).iter().map(|c| c.distance(eye)).fold(0.0, f32::max);
    let seen: Vec<Vec3> = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
        .iter()
        .flat_map(|&(x, y)| {
            let near = inverse.project_point3(Vec3::new(x, y, 0.0));
            let dir = (inverse.project_point3(Vec3::new(x, y, 0.5)) - near).normalize_or_zero();
            [near, near + dir * reach]
        })
        .collect();
    let (a, b) = around(&seen).expect("eight points");
    let (x0, x1) = (lo.x.max(a.x), hi.x.min(b.x));
    let (y0, y1) = (lo.y.max(a.y), hi.y.min(b.y));

    let want = (x1 - x0).max(y1 - y0);
    let (cx, cy, side) = if want > 0.0 && camera.ortho.is_none() && want < radius * 1.2 {
        // Sizes in steps and centres on a grid, so the map stays put while the camera moves a little.
        let side = 1.25f32.powf(want.max(1e-2).log(1.25).ceil()) * 8.0 / 7.0;
        let step = side / 16.0;
        (((x0 + x1) * 0.5 / step).round() * step, ((y0 + y1) * 0.5 / step).round() * step, side)
    } else {
        (middle.x, middle.y, radius * 2.0)
    };
    let h = side * 0.5;
    let margin = radius * 0.1;
    let proj = glam::camera::rh::proj::directx::orthographic(cx - h, cx + h, cy - h, cy + h, -hi.z - margin, -lo.z + margin);
    (proj * look, side / size as f32 * 1.5)
}

/// Matrix of a spot and the normal offset per metre of distance.
pub(crate) fn fit_spot(position: Vec3, forward: Vec3, angle: f32, range: f32, casters: Bounds, size: u32) -> (Mat4, f32) {
    let up = if forward.z.abs() > 0.99 { Vec3::Y } else { Vec3::Z };
    let look = glam::camera::rh::view::look_at_mat4(position, position + forward, up);
    let far = if range > 0.0 { range } else { corners(casters).iter().map(|c| c.distance(position)).fold(1.0, f32::max) };
    let fov = angle.clamp(2.0, 170.0).to_radians();
    let proj = glam::camera::rh::proj::directx::perspective(fov, 1.0, (far * 0.01).max(0.02), far);
    (proj * look, 2.0 * (fov * 0.5).tan() / size as f32 * 1.5)
}
