//! Lattice noise that repeats every whole period, so everything built on it tiles. Coordinates are 0..1 over the texture.

pub fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h = (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995);
    ((h ^ (h >> 15)) & 0xffff) as f32 / 65535.0
}

/// Value noise, 0..1, with `px` by `py` cells over the texture.
pub fn noise(u: f32, v: f32, px: i32, py: i32, seed: u32) -> f32 {
    let (x, y) = (u * px as f32, v * py as f32);
    let (ix, iy) = (x.floor(), y.floor());
    let fade = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy) = (fade(x - ix), fade(y - iy));
    let at = |dx: i32, dy: i32| hash((ix as i32 + dx).rem_euclid(px), (iy as i32 + dy).rem_euclid(py), seed);
    let a = at(0, 0) + (at(1, 0) - at(0, 0)) * fx;
    let b = at(0, 1) + (at(1, 1) - at(0, 1)) * fx;
    a + (b - a) * fy
}

/// Fractal sum of `octaves` noises, 0..1.
pub fn fbm(u: f32, v: f32, px: i32, py: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut total, mut amp) = (0.0, 0.0, 1.0);
    for o in 0..octaves {
        sum += noise(u, v, px << o, py << o, seed + o) * amp;
        total += amp;
        amp *= 0.55;
    }
    sum / total
}

pub struct Cell {
    /// Distance to the nearest point, in cells.
    pub near: f32,
    /// How far the border to the neighbouring cell is, in cells.
    pub border: f32,
    /// Random number of the nearest cell.
    pub id: f32,
}

/// Voronoi cells with `px` by `py` points over the texture.
pub fn voronoi(u: f32, v: f32, px: i32, py: i32, jitter: f32, seed: u32) -> Cell {
    let (x, y) = (u * px as f32, v * py as f32);
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let point = |cx: i32, cy: i32| {
        let (wx, wy) = (cx.rem_euclid(px), cy.rem_euclid(py));
        (
            cx as f32 + 0.5 + (hash(wx, wy, seed) - 0.5) * jitter - x,
            cy as f32 + 0.5 + (hash(wx, wy, seed + 1) - 0.5) * jitter - y,
            hash(wx, wy, seed + 2),
        )
    };
    let around = |f: &mut dyn FnMut(f32, f32, f32)| {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (a, b, id) = point(ix + dx, iy + dy);
                f(a, b, id);
            }
        }
    };
    let mut best = (f32::MAX, 0.0, 0.0, 0.0);
    around(&mut |a, b, id| {
        let d = a * a + b * b;
        if d < best.0 {
            best = (d, a, b, id);
        }
    });
    let mut border = f32::MAX;
    around(&mut |a, b, _| {
        let (dx, dy) = (a - best.1, b - best.2);
        let l = (dx * dx + dy * dy).sqrt();
        if l > 1e-5 {
            border = border.min(((best.1 + a) * dx + (best.2 + b) * dy) * 0.5 / l);
        }
    });
    Cell { near: best.0.sqrt(), border, id: best.3 }
}
