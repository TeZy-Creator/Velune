//! The two texture arrays: procedural patterns, generated when first used, and images given by the app.

const N: u32 = velune_texture::SIZE as u32;

struct Array {
    names: Vec<String>,
    /// Every mip level of every layer, kept because adding a layer re-creates the texture.
    mips: Vec<Vec<Vec<u8>>>,
    format: wgpu::TextureFormat,
    view: wgpu::TextureView,
    dirty: bool,
}

pub(crate) struct Textures {
    patterns: Array,
    images: Array,
}

fn mip_chain(base: Vec<u8>) -> Vec<Vec<u8>> {
    let mut levels = vec![base];
    let mut n = N as usize;
    while n > 1 {
        let last = levels.last().expect("starts with the base");
        let half = n / 2;
        let next = (0..half * half * 4)
            .map(|i| {
                let at = (i / 4 / half * n + i / 4 % half) * 8 + i % 4;
                let sum: u32 = [0, 4, n * 4, n * 4 + 4].iter().map(|d| last[at + d] as u32).sum();
                ((sum + 2) / 4) as u8
            })
            .collect();
        levels.push(next);
        n = half;
    }
    levels
}

/// Box filter to `N` by `N`; `rgba` must be `w * h * 4` bytes.
fn resize(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let n = N as usize;
    let mut out = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        let (y0, y1) = (y * h / n, ((y + 1) * h / n).max(y * h / n + 1));
        for x in 0..n {
            let (x0, x1) = (x * w / n, ((x + 1) * w / n).max(x * w / n + 1));
            let mut sum = [0u64; 4];
            for sy in y0..y1 {
                for p in rgba[(sy * w + x0) * 4..(sy * w + x1) * 4].chunks(4) {
                    sum.iter_mut().zip(p).for_each(|(s, &c)| *s += c as u64);
                }
            }
            out.extend(sum.map(|s| (s / ((y1 - y0) * (x1 - x0)) as u64) as u8));
        }
    }
    out
}

fn create(device: &wgpu::Device, format: wgpu::TextureFormat, layers: u32, size: u32, levels: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: layers },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        // WebGL would otherwise guess a plain or cube texture from the layer count.
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
    })
}

fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

impl Array {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let view = array_view(&create(device, format, 2, 1, 1));
        Array { names: vec![], mips: vec![], format, view, dirty: false }
    }

    fn layer(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }

    fn put(&mut self, name: &str, base: Vec<u8>) -> usize {
        self.dirty = true;
        let mips = mip_chain(base);
        match self.layer(name) {
            Some(i) => {
                self.mips[i] = mips;
                i
            }
            None => {
                self.names.push(name.to_owned());
                self.mips.push(mips);
                self.names.len() - 1
            }
        }
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        let texture = create(device, self.format, (self.mips.len() as u32).max(2), N, N.ilog2() + 1);
        for (layer, mips) in self.mips.iter().enumerate() {
            for (level, data) in mips.iter().enumerate() {
                let size = N >> level;
                let mut at = texture.as_image_copy();
                at.mip_level = level as u32;
                at.origin.z = layer as u32;
                queue.write_texture(
                    at,
                    data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 4), rows_per_image: None },
                    wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                );
            }
        }
        self.view = array_view(&texture);
        true
    }
}

impl Textures {
    pub fn new(device: &wgpu::Device) -> Self {
        Textures {
            patterns: Array::new(device, wgpu::TextureFormat::Rgba8Unorm),
            images: Array::new(device, wgpu::TextureFormat::Rgba8UnormSrgb),
        }
    }

    pub fn set_image(&mut self, id: &str, w: u32, h: u32, rgba: &[u8]) -> bool {
        let ok = w > 0 && h > 0 && w as u64 * h as u64 * 4 == rgba.len() as u64;
        // shortcut: at most 64 images (90 MB with mips); evict unused ones if projects ever need more.
        if ok && (self.images.layer(id).is_some() || self.images.names.len() < 64) {
            self.images.put(id, resize(rgba, w as usize, h as usize));
            return true;
        }
        false
    }

    /// A built-in pattern made elsewhere.
    pub fn set_pattern(&mut self, name: &str, data: &[u8]) -> bool {
        let ok = velune_texture::NAMES.contains(&name) && data.len() == (N * N * 4) as usize;
        if ok && self.patterns.layer(name).is_none() {
            self.patterns.put(name, data.to_vec());
        }
        ok
    }

    /// `(is image, layer)` of a material's texture name, generating the pattern if needed.
    pub fn find(&mut self, name: &str) -> Option<(bool, u32)> {
        if let Some(id) = name.strip_prefix("image:") {
            return self.images.layer(id).map(|i| (true, i as u32));
        }
        let layer = match self.patterns.layer(name) {
            Some(i) => i,
            None => self.patterns.put(name, velune_texture::generate(name)?),
        };
        Some((false, layer as u32))
    }

    /// True when a view changed.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        let a = self.patterns.upload(device, queue);
        self.images.upload(device, queue) || a
    }

    pub fn views(&self) -> [&wgpu::TextureView; 2] {
        [&self.patterns.view, &self.images.view]
    }
}
