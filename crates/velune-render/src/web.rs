use std::collections::HashSet;

use glam::{Vec3, Vec4Swizzles};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

use crate::{Camera, Clip, MeshData, Renderer, pick};

#[wasm_bindgen]
pub struct Viewport {
    renderer: Renderer,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    camera: Camera,
    backend: &'static str,
    adapter: String,
    cpu_ms: f64,
}

fn err(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

#[wasm_bindgen]
impl Viewport {
    pub async fn create(canvas: HtmlCanvasElement, force_webgl: Option<bool>) -> Result<Viewport, JsError> {
        console_error_panic_hook::set_once();
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = if force_webgl.unwrap_or(false) {
            wgpu::Backends::GL
        } else {
            wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
        };
        let instance = wgpu::util::new_instance_with_webgpu_detection(descriptor).await;
        let (width, height) = (canvas.width().max(1), canvas.height().max(1));
        let surface = instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas)).map_err(err)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(err)?;
        let (device, queue) = adapter.request_device(&crate::device_descriptor(&adapter)).await.map_err(err)?;
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or_else(|| err("canvas is not supported by the adapter"))?;
        let formats = surface.get_capabilities(&adapter).formats;
        if let Some(format) = formats.into_iter().find(|f| f.has_srgb_suffix()) {
            config.format = format;
        }
        let backend = match adapter.get_info().backend {
            wgpu::Backend::BrowserWebGpu => "webgpu",
            _ => "webgl2",
        };
        let renderer = Renderer::new(device.clone(), queue.clone(), config.format);
        let adapter = adapter.get_info().name;
        let camera = Camera::default();
        let mut viewport = Viewport { renderer, surface, device, queue, config, camera, backend, adapter, cpu_ms: 0.0 };
        viewport.resize(width, height);
        Ok(viewport)
    }

    pub fn backend(&self) -> String {
        self.backend.into()
    }

    /// JSON: CPU milliseconds, draws and triangles of the last frame, backend and adapter.
    pub fn stats(&self) -> String {
        let s = self.renderer.stats();
        serde_json::json!({
            "cpu_ms": self.cpu_ms, "draws": s.draws, "triangles": s.triangles,
            "backend": self.backend, "adapter": self.adapter,
        })
        .to_string()
    }

    /// "low", "medium" or "high"; wins over the quality in the scene.
    #[wasm_bindgen(js_name = setQuality)]
    pub fn set_quality(&mut self, quality: &str) -> Result<(), JsError> {
        self.renderer.set_quality(serde_json::from_value(quality.into()).map_err(err)?);
        Ok(())
    }

    /// RGBA8 pixels for materials with texture "image:<id>".
    #[wasm_bindgen(js_name = setImage)]
    pub fn set_image(&mut self, id: &str, width: u32, height: u32, rgba: &[u8]) -> Result<(), JsError> {
        if self.renderer.set_image(id, width, height, rgba) { Ok(()) } else { Err(err("image size does not match, or too many images")) }
    }

    #[wasm_bindgen(js_name = setPattern)]
    pub fn set_pattern(&mut self, name: &str, data: &[u8]) -> bool {
        self.renderer.set_pattern(name, data)
    }

    #[wasm_bindgen(js_name = setMesh)]
    pub fn set_mesh(&mut self, key: &str, bytes: &[u8]) -> Result<(), JsError> {
        self.renderer.set_mesh(key, MeshData::from_bytes(bytes).map_err(err)?);
        Ok(())
    }

    /// Positions of vertices of the original mesh, three numbers each; unknown ones are left out.
    pub fn corners(&self, key: &str, verts: Vec<u32>) -> Vec<f32> {
        self.renderer.corners(key, &verts)
    }

    #[wasm_bindgen(js_name = hasMesh)]
    pub fn has_mesh(&self, key: &str) -> bool {
        self.renderer.has_mesh(key)
    }

    #[wasm_bindgen(js_name = retainMeshes)]
    pub fn retain_meshes(&mut self, keys: Vec<String>) {
        self.renderer.retain_meshes(&HashSet::from_iter(keys));
    }

    #[wasm_bindgen(js_name = setScene)]
    pub fn set_scene(&mut self, json: &str) -> Result<(), JsError> {
        self.renderer.set_scene(serde_json::from_str(json).map_err(err)?);
        Ok(())
    }

    #[wasm_bindgen(js_name = setSelected)]
    pub fn set_selected(&mut self, ids: Vec<String>) {
        self.renderer.set_selected(&HashSet::from_iter(ids));
    }

    /// A baked animation; it replaces the scene until the next `setScene`.
    #[wasm_bindgen(js_name = setClip)]
    pub fn set_clip(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        self.renderer.set_clip(Clip::from_bytes(bytes).map_err(err)?);
        Ok(())
    }

    /// Goes to a time of the clip, looking through a camera of the scene if one is given.
    pub fn seek(&mut self, seconds: f32, camera: Option<String>) {
        if let Some(c) = self.renderer.seek(seconds, camera.as_deref()) {
            self.camera = c;
        }
    }

    /// Seconds that effects at rest have been going on.
    #[wasm_bindgen(js_name = setClock)]
    pub fn set_clock(&mut self, seconds: f32) {
        self.renderer.set_clock(seconds);
    }

    #[wasm_bindgen(js_name = setMatrix)]
    pub fn set_matrix(&mut self, id: &str, matrix: &[f32]) -> Result<(), JsError> {
        self.renderer.set_matrix(id, matrix.try_into().map_err(|_| err("matrix needs 16 numbers"))?);
        Ok(())
    }

    #[wasm_bindgen(js_name = setHighlight)]
    pub fn set_highlight(&mut self, json: &str) -> Result<(), JsError> {
        self.renderer.set_highlight(serde_json::from_str(json).map_err(err)?);
        Ok(())
    }

    #[wasm_bindgen(js_name = setCamera)]
    pub fn set_camera(&mut self, json: &str) -> Result<(), JsError> {
        self.camera = serde_json::from_str(json).map_err(err)?;
        Ok(())
    }

    /// Device pixels.
    pub fn resize(&mut self, width: u32, height: u32) {
        let max = self.device.limits().max_texture_dimension_2d;
        (self.config.width, self.config.height) = (width.clamp(1, max), height.clamp(1, max));
        self.surface.configure(&self.device, &self.config);
    }

    pub fn render(&mut self) -> Result<(), JsError> {
        use wgpu::CurrentSurfaceTexture as Frame;
        let mut frame = self.surface.get_current_texture();
        if matches!(frame, Frame::Outdated | Frame::Lost) {
            self.surface.configure(&self.device, &self.config);
            frame = self.surface.get_current_texture();
        }
        let (texture, suboptimal) = match frame {
            Frame::Success(t) => (t, false),
            Frame::Suboptimal(t) => (t, true),
            Frame::Timeout | Frame::Occluded => return Ok(()),
            _ => return Err(err("could not get a surface texture")),
        };
        let view = texture.texture.create_view(&Default::default());
        let clock = web_sys::window().and_then(|w| w.performance());
        let now = || clock.as_ref().map_or(0.0, |c| c.now());
        let start = now();
        self.renderer.render(&view, self.config.width, self.config.height, &self.camera);
        self.cpu_ms = now() - start;
        self.queue.present(texture);
        if suboptimal {
            self.surface.configure(&self.device, &self.config);
        }
        Ok(())
    }

    pub fn pick(&self, x: f32, y: f32, px: f32) -> Option<String> {
        let hit = self.renderer.pick(&self.camera, self.config.width, self.config.height, x, y, px)?;
        serde_json::to_string(&hit).ok()
    }

    /// [x, y, depth, visible]
    pub fn project(&self, x: f32, y: f32, z: f32) -> Vec<f32> {
        let (w, h) = (self.config.width, self.config.height);
        let clip = self.camera.view_proj(w, h, self.renderer.bounds(None)) * Vec3::new(x, y, z).extend(1.0);
        let screen = pick::to_screen(clip, w, h);
        let visible = clip.w > 0.0 && clip.xy().abs().max_element() <= clip.w && (0.0..=clip.w).contains(&clip.z);
        vec![screen.x, screen.y, clip.z / clip.w, visible as u32 as f32]
    }

    /// [ox, oy, oz, dx, dy, dz]
    pub fn ray(&self, x: f32, y: f32) -> Vec<f32> {
        let (o, d) = self.camera.ray(self.config.width, self.config.height, x, y, self.renderer.bounds(None));
        [o.to_array(), d.to_array()].concat()
    }

    /// min xyz, max xyz; empty when there is nothing.
    pub fn bounds(&self, id: Option<String>) -> Vec<f32> {
        self.renderer.bounds(id.as_deref()).map_or(vec![], |(a, b)| [a.to_array(), b.to_array()].concat())
    }

    #[wasm_bindgen(js_name = boxPick)]
    pub fn box_pick(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> String {
        let ids: Vec<&str> = self
            .renderer
            .scene
            .objects
            .iter()
            .filter(|o| !o.ghost)
            .filter(|o| {
                self.renderer.bounds(Some(&o.id)).is_some_and(|(a, b)| {
                    let c = (a + b) * 0.5;
                    let p = self.project(c.x, c.y, c.z);
                    p[3] == 1.0
                        && (x0.min(x1)..=x0.max(x1)).contains(&p[0])
                        && (y0.min(y1)..=y0.max(y1)).contains(&p[1])
                })
            })
            .map(|o| o.id.as_str())
            .collect();
        serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into())
    }
}
