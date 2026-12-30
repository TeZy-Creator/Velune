use std::collections::VecDeque;
use std::sync::mpsc::Receiver;

use anyhow::{Result, anyhow, ensure};

use crate::{Camera, Highlight, Hit, MeshData, Renderer, Scene};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Offscreen renderer for agents: scene in, RGBA8 pixels out.
pub struct Headless {
    pub renderer: Renderer,
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: wgpu::AdapterInfo,
    /// The last targets, with their size.
    targets: ((u32, u32), Vec<(wgpu::Texture, wgpu::Buffer)>),
    /// Pictures of a film that the graphics card still works on.
    film: VecDeque<Shot>,
}

struct Shot {
    size: (u32, u32),
    target: usize,
    work: Option<wgpu::SubmissionIndex>,
    ready: Receiver<Result<(), wgpu::BufferAsyncError>>,
}

/// Bytes from one row of a picture to the next.
fn row(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

impl Headless {
    /// The environment variable `VELUNE_GPU` picks the adapter whose name contains it.
    pub fn new() -> Result<Self> {
        pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
            let mut adapters = vec![];
            let mut failure = anyhow!("no GPU adapter");
            if let Ok(wanted) = std::env::var("VELUNE_GPU").map(|w| w.to_lowercase()) {
                let all = instance.enumerate_adapters(wgpu::Backends::all()).await;
                let names: Vec<String> = all.iter().map(|a| a.get_info().name).collect();
                failure = anyhow!("no GPU adapter matches VELUNE_GPU={wanted}; found {names:?}");
                adapters.extend(all.into_iter().filter(|a| a.get_info().name.to_lowercase().contains(&wanted)));
            } else {
                for force_fallback_adapter in [false, true] {
                    let options = wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::HighPerformance,
                        force_fallback_adapter,
                        ..Default::default()
                    };
                    match instance.request_adapter(&options).await {
                        Ok(a) => adapters.push(a),
                        Err(e) => failure = e.into(),
                    }
                }
            }
            for adapter in adapters {
                match adapter.request_device(&crate::device_descriptor(&adapter)).await {
                    Ok((device, queue)) => {
                        let renderer = Renderer::new(device.clone(), queue.clone(), FORMAT);
                        return Ok(Self { renderer, device, queue, adapter: adapter.get_info(), targets: Default::default(), film: Default::default() });
                    }
                    Err(e) => failure = e.into(),
                }
            }
            Err(failure)
        })
    }

    /// Adapter name and graphics API.
    pub fn adapter(&self) -> String {
        format!("{} ({:?})", self.adapter.name, self.adapter.backend)
    }

    pub fn set_mesh(&mut self, key: &str, mesh: &MeshData) {
        self.renderer.set_mesh(key, mesh.clone());
    }

    pub fn set_highlight(&mut self, highlight: Highlight) {
        self.renderer.set_highlight(highlight);
    }

    /// Pictures to draw into with buffers to read them from; the last ones are kept.
    fn targets(&mut self, width: u32, height: u32, count: usize) -> &[(wgpu::Texture, wgpu::Buffer)] {
        if self.targets.0 != (width, height) {
            self.targets = ((width, height), vec![]);
        }
        while self.targets.1.len() < count {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: row(width) as u64 * height as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.targets.1.push((texture, buffer));
        }
        &self.targets.1[..count]
    }

    /// Draws the current scene and waits for the GPU, without reading the pixels back.
    pub fn draw(&mut self, camera: &Camera, width: u32, height: u32) -> Result<()> {
        let view = self.targets(width, height, 1)[0].0.create_view(&Default::default());
        self.renderer.render(&view, width, height, camera);
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        Ok(())
    }

    /// Tightly packed RGBA8 (sRGB). Sides are clamped to 1..=4096, so check the length if you ask for more.
    pub fn render(&mut self, scene: &Scene, camera: &Camera, width: u32, height: u32) -> Result<Vec<u8>> {
        self.renderer.set_scene(scene.clone());
        self.pixels(camera, width, height)
    }

    /// The same for what the renderer shows now.
    pub fn pixels(&mut self, camera: &Camera, width: u32, height: u32) -> Result<Vec<u8>> {
        Ok(self.views(std::slice::from_ref(camera), width, height)?.remove(0))
    }

    /// One picture per camera. The GPU gets all the work before anybody waits for it.
    pub fn views(&mut self, cameras: &[Camera], width: u32, height: u32) -> Result<Vec<Vec<u8>>> {
        let max = self.device.limits().max_texture_dimension_2d.min(4096);
        let size = (width.clamp(1, max), height.clamp(1, max));
        // What a film that broke off has left behind.
        while let Some(s) = self.film.pop_front() {
            self.develop(s)?;
        }
        let shots: Vec<Shot> = cameras.iter().enumerate().map(|(i, c)| self.shoot(c, size, i)).collect();
        shots.into_iter().map(|s| self.develop(s)).collect()
    }

    /// The next picture of a film, or with `None` one that is still to come. It returns pictures in order but later than they were asked
    /// for, because the graphics card draws the next ones while somebody uses the last.
    pub fn film(&mut self, camera: Option<&Camera>, width: u32, height: u32) -> Result<Option<Vec<u8>>> {
        const AHEAD: usize = 2;
        let done = match self.film.len() > AHEAD || camera.is_none() {
            true => self.film.pop_front(),
            false => None,
        };
        let target = done.as_ref().map_or(self.film.len(), |s| s.target);
        let pixels = done.map(|s| self.develop(s)).transpose()?;
        if let Some(c) = camera {
            let shot = self.shoot(c, (width, height), target);
            self.film.push_back(shot);
        }
        Ok(pixels)
    }

    /// Sends a picture to the graphics card.
    fn shoot(&mut self, camera: &Camera, size: (u32, u32), target: usize) -> Shot {
        let (texture, buffer) = self.targets(size.0, size.1, target + 1)[target].clone();
        self.renderer.render(&texture.create_view(&Default::default()), size.0, size.1, camera);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row(size.0)), rows_per_image: None },
            },
            texture.size(),
        );
        let work = self.queue.submit([encoder.finish()]);
        let (tx, ready) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        Shot { size, target, work, ready }
    }

    /// Waits for a picture and takes it.
    fn develop(&self, shot: Shot) -> Result<Vec<u8>> {
        self.device.poll(wgpu::PollType::Wait { submission_index: shot.work, timeout: None })?;
        shot.ready.recv()??;
        let (width, height) = shot.size;
        let buffer = &self.targets.1[shot.target].1;
        let data = buffer.get_mapped_range(..)?;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        data.chunks(row(width) as usize).for_each(|r| pixels.extend_from_slice(&r[..width as usize * 4]));
        ensure!(pixels.len() == (width * height * 4) as usize, "short readback");
        drop(data);
        buffer.unmap();
        Ok(pixels)
    }

    /// Picks in the scene of the last `render` call.
    pub fn pick(&self, camera: &Camera, width: u32, height: u32, x: f32, y: f32, px: f32) -> Option<Hit> {
        self.renderer.pick(camera, width, height, x, y, px)
    }
}

const _: fn() = || {
    fn send<T: Send>() {}
    send::<Headless>();
};
