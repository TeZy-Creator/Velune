//! Tileable procedural surface textures.
//! Each texel: R = mix between the material colour and color2, G,B = tangent-space normal x,y (128 = flat),
//! A = roughness offset (128 = none).

mod noise;
mod patterns;

pub const SIZE: usize = 512;
pub const NAMES: &[&str] = &[
    "wood", "planks", "brick", "tiles", "concrete", "stone", "marble", "grain", "brushed", "fabric", "leather", "grass", "sand",
    "rust", "checker", "stripes", "water", "snow", "bark", "roof",
];

/// `SIZE * SIZE * 4` bytes of linear data, rows from the top; `None` for an unknown name.
pub fn generate(name: &str) -> Option<Vec<u8>> {
    let (pattern, relief) = patterns::find(name)?;
    let mut height = vec![0f32; SIZE * SIZE];
    let mut out = vec![0u8; SIZE * SIZE * 4];
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    for (y, row) in out.chunks_mut(SIZE * 4).enumerate() {
        for (x, px) in row.chunks_mut(4).enumerate() {
            let t = pattern((x as f32 + 0.5) / SIZE as f32, (y as f32 + 0.5) / SIZE as f32);
            height[y * SIZE + x] = t.height;
            (px[0], px[3]) = (byte(t.mix), byte(0.5019 + t.rough));
        }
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
