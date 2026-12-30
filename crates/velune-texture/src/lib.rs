//! Tileable procedural surface textures.
//! Each texel: R = mix between the material colour and color2, G,B = tangent-space normal x,y (128 = flat),
//! A = roughness offset (128 = none).

mod noise;
mod patterns;

use std::sync::OnceLock;

pub const SIZE: usize = 512;
pub const NAMES: &[&str] = &[
    "wood", "planks", "brick", "tiles", "concrete", "stone", "marble", "grain", "brushed", "fabric", "leather", "grass", "sand",
    "rust", "checker", "stripes", "water", "snow", "bark", "roof",
];

/// The same as `generate`, made once and kept. Whoever asks while it is being made waits for it.
pub fn shared(name: &str) -> Option<&'static [u8]> {
    static MADE: [OnceLock<Vec<u8>>; NAMES.len()] = [const { OnceLock::new() }; NAMES.len()];
    let i = NAMES.iter().position(|n| *n == name)?;
    Some(MADE[i].get_or_init(|| generate(name).expect("a name from the list")))
}

/// `SIZE * SIZE * 4` bytes of linear data, rows from the top; `None` for an unknown name.
pub fn generate(name: &str) -> Option<Vec<u8>> {
    let (pattern, relief) = patterns::find(name)?;
    let mut height = vec![0f32; SIZE * SIZE];
    let mut out = vec![0u8; SIZE * SIZE * 4];
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let rows = |from: usize, out: &mut [u8], height: &mut [f32]| {
        for (i, (px, h)) in out.chunks_mut(4).zip(height).enumerate() {
            let t = pattern(((i % SIZE) as f32 + 0.5) / SIZE as f32, ((from + i / SIZE) as f32 + 0.5) / SIZE as f32);
            *h = t.height;
            (px[0], px[3]) = (byte(t.mix), byte(0.5019 + t.rough));
        }
    };
    // The browser build has no threads; there the app sends finished textures.
    let parts = if cfg!(target_arch = "wasm32") { 1 } else { 8 };
    if parts == 1 {
        rows(0, &mut out, &mut height);
    } else {
        let n = SIZE / parts;
        std::thread::scope(|s| {
            for (i, (o, h)) in out.chunks_mut(n * SIZE * 4).zip(height.chunks_mut(n * SIZE)).enumerate() {
                let rows = &rows;
                s.spawn(move || rows(i * n, o, h));
            }
        });
    }
    let at = |x: usize, y: usize| height[(y % SIZE) * SIZE + x % SIZE];
    for y in 0..SIZE {
        for x in 0..SIZE {
            // Slopes of the height field, wrapping around so that the seam is as smooth as the rest.
            let nx = (at(x + SIZE - 1, y) - at(x + 1, y)) * relief;
            let ny = (at(x, y + SIZE - 1) - at(x, y + 1)) * relief;
            let l = (nx * nx + ny * ny + 1.0).sqrt();
            out[(y * SIZE + x) * 4 + 1] = byte(0.5019 + nx / l * 0.5);
            out[(y * SIZE + x) * 4 + 2] = byte(0.5019 + ny / l * 0.5);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_name() {
        assert!(generate("plaid").is_none() && generate("").is_none());
    }

    #[test]
    fn every_name_has_the_right_size_and_tiles() {
        for name in NAMES {
            let t = generate(name).unwrap();
            assert_eq!(t.len(), SIZE * SIZE * 4, "{name}");
            // The step across the seam is no rougher than the steps inside the picture.
            for c in 0..4 {
                let at = |x: usize, y: usize| t[(y * SIZE + x) * 4 + c] as f64;
                let step = |a: usize, b: usize, columns: bool| {
                    (0..SIZE).map(|i| if columns { (at(a, i) - at(b, i)).abs() } else { (at(i, a) - at(i, b)).abs() }).sum::<f64>()
                };
                for columns in [true, false] {
                    let worst = (0..SIZE - 1).map(|i| step(i, i + 1, columns)).fold(0.0, f64::max);
                    let seam = step(SIZE - 1, 0, columns);
                    assert!(seam <= worst * 1.05 + SIZE as f64, "{name} channel {c}: seam {seam}, inside {worst}");
                }
            }
        }
    }

    #[test]
    fn deterministic() {
        assert_eq!(generate("stone"), generate("stone"));
    }
}
