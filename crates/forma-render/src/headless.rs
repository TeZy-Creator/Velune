use anyhow::{Result, anyhow, ensure};

use crate::{Camera, Highlight, Hit, MeshData, Renderer, Scene};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Offscreen renderer for agents: scene in, RGBA8 pixels out.
pub struct Headless {
    pub renderer: Renderer,
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: wgpu::AdapterInfo,
    /// The last target, with its size.
    target: Option<((u32, u32), wgpu::Texture, wgpu::Buffer)>,
}

impl Headless {
    /// The environment variable `FORMA_GPU` picks the adapter whose name contains it.
    pub fn new() -> Result<Self> {
        pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
            let mut adapters = vec![];
            let mut failure = anyhow!("no GPU adapter");
            if let Ok(wanted) = std::env::var("FORMA_GPU").map(|w| w.to_lowercase()) {
                let all = instance.enumerate_adapters(wgpu::Backends::all()).await;
                let names: Vec<String> = all.iter().map(|a| a.get_info().name).collect();
                failure = anyhow!("no GPU adapter matches FORMA_GPU={wanted}; found {names:?}");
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
                        return Ok(Self { renderer, device, queue, adapter: adapter.get_info(), target: None });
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
        self.renderer.set_mesh(key, mesh);
    }

    pub fn set_highlight(&mut self, highlight: Highlight) {
        self.renderer.set_highlight(highlight);
    }

    fn target(&mut self, width: u32, height: u32) -> &((u32, u32), wgpu::Texture, wgpu::Buffer) {
        if self.target.as_ref().is_none_or(|t| t.0 != (width, height)) {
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
            let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: row as u64 * height as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.target = Some(((width, height), texture, buffer));
        }
        self.target.as_ref().expect("created above")
    }

    /// Draws the current scene and waits for the GPU, without reading the pixels back.
    pub fn draw(&mut self, camera: &Camera, width: u32, height: u32) -> Result<()> {
        let view = self.target(width, height).1.create_view(&Default::default());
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
        let max = self.device.limits().max_texture_dimension_2d.min(4096);
        let (width, height) = (width.clamp(1, max), height.clamp(1, max));
        let (_, texture, buffer) = self.target(width, height).clone();
        self.renderer.render(&texture.create_view(&Default::default()), width, height, camera);

        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        let data = buffer.get_mapped_range(..)?;
        let pixels: Vec<u8> =
            data.chunks(row as usize).flat_map(|r| &r[..width as usize * 4]).copied().collect();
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
